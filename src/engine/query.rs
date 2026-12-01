//! getRecords: one scope + one sort -> key ranges, merged across access levels (ARCHITECTURE.md, "Query views").

use super::access::{can_read, is_active_subscriber, is_granted, parse_level, Caller};
use super::json::*;
use super::write::{norm_cond, record_by_id, record_by_unique_id, resolve_record_id};
use super::Db;
use crate::codec::body::{self, Meta};
use crate::codec::ids::base62_fixed;
use crate::codec::keys::*;
use crate::codec::loose::loosen;
use crate::codec::text::{clean_name, rev_chars, rev_name};
use crate::error::{ApiError, ApiResult};
use crate::store::{CF_IX, CF_REC};
use rocksdb::ReadOptions;
use serde_json::{json, Value};

struct IndexQ {
    name: String,
    value: Option<Val>,
    cond: &'static str,
    range: Option<Val>,
    loose: bool,
}

/// What the planner produced: sort-relative ranges, plus how to drop duplicates.
struct Plan {
    ranges: Vec<(Vec<u8>, Vec<u8>)>,
    /// compound child search: (sort kind, ranges) used to keep one key per record
    dedup: Option<u8>,
}

fn full(p: Vec<u8>) -> (Vec<u8>, Vec<u8>) {
    let e = prefix_end(&p);
    (p, e)
}

fn sep_end(mut v: Vec<u8>) -> Vec<u8> {
    v.push(SEP);
    v.push(END);
    v
}

fn with(mut a: Vec<u8>, b: &[u8]) -> Vec<u8> {
    a.extend_from_slice(b);
    a
}

fn parse_index_q(v: &Value) -> ApiResult<IndexQ> {
    let o = v.as_object().ok_or_else(|| ApiError::invalid("query.index must be {name, value, condition}."))?;
    only_keys(o, "query.index", &["name", "value", "condition", "range", "match"])?;
    let raw_name = req_str(o, "name")?;
    let name = if raw_name.starts_with('$') { raw_name.to_string() } else { clean_name("index name", raw_name)? };
    let value = match o.get("value") {
        None | Some(Value::Null) => None,
        Some(v) => Some(to_val(v, "query.index.value")?),
    };
    let cond = match opt_str(o, "condition")? {
        None => "=",
        Some(c) => norm_cond(c, false)?,
    };
    let range = match o.get("range") {
        None | Some(Value::Null) => None,
        Some(v) => Some(to_val(v, "query.index.range")?),
    };
    let loose = match opt_str(o, "match")? {
        None | Some("exact") => false,
        Some("loose") => true,
        Some(m) => return Err(ApiError::invalid(format!("Unknown match \"{m}\". Use \"exact\" or \"loose\"."))),
    };
    if range.is_some() {
        if cond != "=" {
            return Err(ApiError::invalid("Use either a condition or a range, not both."));
        }
        match (&value, &range) {
            (Some(a), Some(b)) if a.type_byte() == b.type_byte() => {}
            _ => return Err(ApiError::invalid("A range needs a value of the same type (range = from value to range).")),
        }
    }
    if value.is_none() && cond != "=" {
        return Err(ApiError::invalid("A condition needs a value."));
    }
    Ok(IndexQ { name, value, cond, range, loose })
}

fn plan_u64(kind: u8, q: &IndexQ) -> ApiResult<Plan> {
    let num = |v: &Val| match v {
        Val::Num(n) if *n >= 0.0 => Ok(*n as u64),
        _ => Err(ApiError::invalid(format!("{} takes a number 0 or more.", q.name))),
    };
    let k = vec![kind];
    let Some(v) = &q.value else { return Ok(Plan { ranges: vec![full(k)], dedup: None }) };
    let e = num(v)?.to_be_bytes();
    let ke = with(k.clone(), &e);
    let r = if let Some(hi) = &q.range {
        (ke, with(with(k.clone(), &num(hi)?.to_be_bytes()), &[END]))
    } else {
        match q.cond {
            "=" => full(ke),
            ">" => (with(ke, &[END]), with(k, &[END])),
            "<" => (k, ke),
            ">=" => (ke, with(k, &[END])),
            _ => (k, with(ke, &[END])),
        }
    };
    Ok(Plan { ranges: vec![r], dedup: None })
}

fn plan_uploaded(q: &IndexQ) -> ApiResult<Plan> {
    let ts = |v: &Val| match v {
        Val::Num(n) if *n >= 0.0 => Ok(base62_fixed(*n as u64, 7)),
        _ => Err(ApiError::invalid("$uploaded takes a time in milliseconds.")),
    };
    let k = vec![S_REC];
    let Some(v) = &q.value else { return Ok(Plan { ranges: vec![full(k)], dedup: None }) };
    let kt = with(k.clone(), ts(v)?.as_bytes());
    let r = if let Some(hi) = &q.range {
        (kt, with(with(k.clone(), ts(hi)?.as_bytes()), &[END]))
    } else {
        match q.cond {
            "=" => full(kt),
            ">" => (with(kt, &[END]), with(k, &[END])),
            "<" => (k, kt),
            ">=" => (kt, with(k, &[END])),
            _ => (k, with(kt, &[END])),
        }
    };
    Ok(Plan { ranges: vec![r], dedup: None })
}

fn plan_custom(q: &IndexQ) -> ApiResult<Plan> {
    if q.name.ends_with('.') {
        return plan_compound(q);
    }
    let Some(v0) = &q.value else {
        return Ok(Plan { ranges: vec![full(sort_idx_base(S_IDX, &q.name))], dedup: None });
    };
    let (kind, rkind, v, hi) = if q.loose {
        let Val::Str(s) = v0 else { return Err(ApiError::invalid("Loose match works on string values only.")) };
        let l = loosen(s);
        if l.text.is_empty() {
            return Err(ApiError::invalid("The search text is empty after loosening (it had only spaces or punctuation)."));
        }
        let hi = match &q.range {
            Some(Val::Str(h)) => Some(Val::Str(loosen(h).text)),
            _ => None,
        };
        if l.is_initials_query() {
            (S_INI, S_INI_REV, Val::Str(l.initials), hi)
        } else {
            (S_LOOSE, S_LOOSE_REV, Val::Str(l.text), hi)
        }
    } else {
        (S_IDX, S_REV, v0.clone(), q.range.clone())
    };
    let base = sort_idx_base(kind, &q.name);
    let t = typed(&v);
    let ty = v.type_byte();
    let r = if let Some(h) = &hi {
        (sep(with(base.clone(), &t)), sep_end(with(base, &typed(h))))
    } else {
        match (q.cond, &v) {
            ("=", _) => full(sep(with(base, &t))),
            (">", _) => (with(sep(with(base.clone(), &t)), &[END]), with(base, &[ty + 1])),
            ("<", _) => (with(base.clone(), &[ty]), sep(with(base, &t))),
            (">=", Val::Str(_)) => full(with(base, &t)),
            (">=", _) => (sep(with(base.clone(), &t)), with(base, &[ty + 1])),
            ("<=", Val::Str(s)) => full(with(sort_idx_base(rkind, &rev_name(&q.name)), &typed_str(&rev_chars(s)))),
            _ => (with(base.clone(), &[ty]), sep_end(with(base, &t))),
        }
    };
    Ok(Plan { ranges: vec![r], dedup: None })
}

/// `name.` + child segment.
fn plan_compound(q: &IndexQ) -> ApiResult<Plan> {
    if q.loose || q.range.is_some() {
        return Err(ApiError::invalid("A name ending in '.' searches child names; use =, >= or <= with a string."));
    }
    let parent = q.name.as_str();
    let ip = with(vec![S_IDX], parent.as_bytes());
    let child = match &q.value {
        None => return Ok(Plan { ranges: vec![full(ip)], dedup: Some(S_IDX) }),
        Some(Val::Str(s)) => s.clone(),
        Some(_) => return Err(ApiError::invalid("A name ending in '.' takes a child name (a string) as its value.")),
    };
    Ok(match q.cond {
        "=" => {
            let p = with(ip, child.as_bytes());
            Plan { ranges: vec![full(sep(p.clone())), full(with(p, b"."))], dedup: Some(S_IDX) }
        }
        ">=" => Plan { ranges: vec![full(with(ip, child.as_bytes()))], dedup: Some(S_IDX) },
        "<=" => {
            let rp = format!("{}.{}", rev_name(parent.trim_end_matches('.')), rev_chars(&child));
            Plan { ranges: vec![full(with(vec![S_REV], rp.as_bytes()))], dedup: Some(S_REV) }
        }
        _ => return Err(ApiError::invalid("A name ending in '.' searches child names; use =, >= or <=.")),
    })
}

fn sort_idx_base(kind: u8, name: &str) -> Vec<u8> {
    let mut k = vec![kind];
    k.extend_from_slice(name.as_bytes());
    k.push(SEP);
    k
}

fn sep(mut v: Vec<u8>) -> Vec<u8> {
    v.push(SEP);
    v
}

/// Keep a record only at its first matching key in scan order (compound child searches).
fn dedup_keep(m: &Meta, kind: u8, ranges: &[(Vec<u8>, Vec<u8>)], this: &[u8], asc: bool) -> bool {
    let mut parts: Vec<Vec<u8>> = vec![];
    for (n, v) in &m.index {
        let p = if kind == S_IDX {
            sort_idx(S_IDX, n, &typed(v))
        } else {
            let tv = match v {
                Val::Str(s) => typed_str(&rev_chars(s)),
                _ => typed(v),
            };
            sort_idx(S_REV, &rev_name(n), &tv)
        };
        if ranges.iter().any(|(lo, hi)| p.as_slice() >= lo.as_slice() && p.as_slice() < hi.as_slice()) {
            parts.push(p);
        }
    }
    let best = if asc { parts.iter().min() } else { parts.iter().max() };
    best.map(|b| b.as_slice() == this).unwrap_or(true)
}

pub fn record_from_bytes(id: &str, bytes: &[u8]) -> Option<(Meta, Value)> {
    let (m, d) = body::decode(bytes)?;
    let j = super::json::record_json(id, &m, d);
    Some((m, j))
}

/// getRecords, answered as a JSON value (for the admin socket and deleteRecords by query).
pub fn get_records(db: &Db, c: &Caller, body: &Value) -> ApiResult<Value> {
    let (list, cursor, end) = get_records_with(db, c, body, false, &mut |id, m, data| super::json::record_json(id, m, data), None)?;
    Ok(page(list, cursor, end))
}

/// A getRecords body that asks only for public records: a collection at access level 00
/// (`collection: {name, access_level: "00"}`), with no subscription, reference, record id, unique id, private key
/// or `$user_id`. Every record in that range may be read by anyone, so such a query needs no session.
pub fn is_public_query(body: &Value) -> bool {
    let Some(q) = body.get("query").and_then(Value::as_object) else { return false };
    let Some(c) = q.get("collection").and_then(Value::as_object) else { return false };
    let set = |o: &serde_json::Map<String, Value>, k: &str| o.get(k).is_some_and(|v| !v.is_null());
    c.get("access_level").and_then(Value::as_str) == Some("00")
        && !set(c, "subscription")
        && !["reference", "record_id", "unique_id", "private_key"].iter().any(|k| set(q, k))
        && q.get("index").and_then(|i| i.get("name")).and_then(Value::as_str) != Some("$user_id")
}

/// A public query (`is_public_query`), answered with no session and no access check: it reads only the level-00
/// range of the collection, where every record may be read by anyone. Written as JSON text like get_records_bytes.
pub fn get_records_public_bytes(db: &Db, body: &Value) -> ApiResult<Vec<u8>> {
    records_bytes(db, &Caller::public(), body, true)
}

/// getRecords as JSON text: every record written straight into one buffer, then the page around them. A public query
/// reads each record's meta in place (meta_ref), as it only writes it into the answer.
fn records_bytes(db: &Db, c: &Caller, body: &Value, public: bool) -> ApiResult<Vec<u8>> {
    let items = std::cell::RefCell::new(Vec::<u8>::with_capacity(64 * 1024));
    // a public query is anonymous (it has no token): its answer leaves out the uploader's ip and agent key id
    let mut render = |id: &str, m: &Meta, data: &[u8]| {
        let mut out = items.borrow_mut();
        if !out.is_empty() {
            out.push(b',');
        }
        super::json::write_record(&mut out, id, m, data, public);
    };
    let mut in_place = |id: &str, bytes: &[u8]| -> Option<()> {
        let (m, data) = crate::codec::meta_ref::decode_ref(bytes)?;
        // anything but a public record is left to the check after the full decode
        if m.level != "00" || m.sub.is_subscription_record {
            return None;
        }
        let mut out = items.borrow_mut();
        if !out.is_empty() {
            out.push(b',');
        }
        super::json::write_record(&mut out, id, &m, data, true);
        Some(())
    };
    let raw: Option<&mut Raw<()>> = if public { Some(&mut in_place) } else { None };
    let (_, cursor, end) = get_records_with(db, c, body, public, &mut render, raw)?;
    let page = super::json::page_bytes_joined(&items.borrow(), cursor, end);
    Ok(page)
}

/// Renders a record from its stored bytes alone (no decoded `Meta`), for a query that checks no access; `None` when
/// it cannot, and the record is then decoded and rendered as usual.
type Raw<'r, T> = dyn FnMut(&str, &[u8]) -> Option<T> + 'r;

/// getRecords, answered as JSON text (the HTTP API): the same answer as `get_records`, written straight
/// from the stored records without building a JSON tree.
pub fn get_records_bytes(db: &Db, c: &Caller, body: &Value) -> ApiResult<Vec<u8>> {
    records_bytes(db, c, body, false)
}

type Page<T> = (Vec<T>, Option<Vec<u8>>, bool);

/// The query itself; `render` turns each readable record into the answer's form. `public`: a query for public
/// records with nobody signed in (is_public_query); the records are not checked one by one, so it is refused unless
/// the scope is exactly the collection's level-00 range.
fn get_records_with<T>(db: &Db, c: &Caller, body: &Value, public: bool, render: &mut impl FnMut(&str, &Meta, &[u8]) -> T, raw: Option<&mut Raw<T>>) -> ApiResult<Page<T>> {
    let q = super::json::query_ref(body, true)?;
    let qo = q.as_object().ok_or_else(|| ApiError::invalid("query must be an object."))?;
    only_keys(qo, "query", &["record_id", "unique_id", "collection", "index", "tag", "reference", "private_key"])?;
    let f = fetch_opts(body, true)?;
    let private_key = opt_str(qo, "private_key")?;
    // a public query reads ranges only, never a record by id
    if public && (qo.get("record_id").is_some_and(|v| !v.is_null()) || qo.get("unique_id").is_some_and(|v| !v.is_null())) {
        return Err(ApiError::unauthorized("Sign in first: send Authorization: Bearer <session token or agent key>."));
    }

    // direct lookups
    let direct = match (opt_str(qo, "record_id")?, opt_str(qo, "unique_id")?) {
        (Some(r), _) => Some((record_by_id(db, r)?, format!("Record {r} does not exist."))),
        (None, Some(u)) => Some((record_by_unique_id(db, u)?, format!("No record has the unique id {u}."))),
        _ => None,
    };
    if let Some((found, missing)) = direct {
        let id = found.ok_or_else(|| ApiError::not_found(missing.clone()))?;
        let (m, data) = db.load_record(&id)?.ok_or_else(|| ApiError::not_found(missing))?;
        if !can_read(db, c, &id, &m, private_key)? {
            return Err(ApiError::denied(format!("You have no access to record {id}.")));
        }
        return Ok((vec![render(&id, &m, &data)], None, true));
    }

    // scope
    let (coll, level, sub) = match qo.get("collection") {
        Some(Value::String(s)) => (clean_name("collection name", s)?, None, None),
        Some(Value::Object(o)) => (
            clean_name("collection name", req_str(o, "name")?)?,
            o.get("access_level").filter(|v| !v.is_null()).map(parse_level).transpose()?,
            opt_str(o, "subscription")?.map(String::from),
        ),
        _ => return Err(ApiError::invalid("query.collection is required (a name, or {name, access_level, subscription}).")),
    };
    c.check_coll(&coll)?;
    let tag = opt_str(qo, "tag")?.map(|t| clean_name("tag", t)).transpose()?.unwrap_or_default();
    let mut index = qo.get("index").filter(|v| !v.is_null()).map(parse_index_q).transpose()?;

    let (mut view, mut owner) = (V_COLL, String::new());
    match qo.get("reference") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) => {
            view = V_REF;
            owner = resolve_record_id(db, s)?.ok_or_else(|| ApiError::not_found(format!("The referenced record {s} does not exist.")))?;
        }
        Some(Value::Object(o)) => {
            if let Some(u) = opt_str(o, "user_id")? {
                view = V_USER;
                owner = u.to_string();
            } else if let Some(r) = opt_str(o, "record_id")? {
                view = V_REF;
                owner = record_by_id(db, r)?.ok_or_else(|| ApiError::not_found(format!("The referenced record {r} does not exist.")))?;
            } else if let Some(u) = opt_str(o, "unique_id")? {
                view = V_REF;
                owner = record_by_unique_id(db, u)?.ok_or_else(|| ApiError::not_found(format!("No record has the unique id {u}.")))?;
            }
        }
        Some(_) => return Err(ApiError::invalid("query.reference must be a record id, unique id, or {user_id}.")),
    }
    // $user_id: one user's records. With a record reference it is "that user's records pointing to the
    // target", read from the refby keys (X target user collection level sub); the reference is kept.
    let mut ref_user: Option<String> = None;
    if let Some(ix) = &index {
        if ix.name == "$user_id" {
            let Some(Val::Str(u)) = &ix.value else { return Err(ApiError::invalid("$user_id takes a user id.")) };
            if view == V_REF {
                ref_user = Some(u.clone());
            } else {
                view = V_USER;
                owner = u.clone();
            }
            index = None;
        }
    }
    // The reference rule (as in skapi): the user who uploaded the referenced record, and the users it
    // was shared with, have every right to read the records that reference it: every level the
    // collection uses, every private record, every subscription record. Anyone else reads levels up
    // to their own, no private records (not even their own), and subscription records only as a
    // subscriber. Decided once here, so the scopes below need no per-record filtering for it.
    let ref_access = view == V_REF && (c.admin || {
        let mine = db.load_meta(&owner)?.map(|tm| tm.user_id == c.user_id).unwrap_or(false);
        mine || is_granted(db, &owner, &c.user_id)?
    });
    let sub = sub.unwrap_or_default();
    if public && !(view == V_COLL && level.as_deref() == Some("00") && sub.is_empty() && ref_user.is_none() && private_key.is_none()) {
        return Err(ApiError::unauthorized("Sign in first: send Authorization: Bearer <session token or agent key>."));
    }
    if !sub.is_empty() && !c.admin && !ref_access && sub != c.user_id && !is_active_subscriber(db, &sub, &c.user_id)? {
        return Err(ApiError::denied(format!("These are subscription records of user {sub}; subscribe to them first.")));
    }

    // levels
    let mk = |view: u8, owner: &str, lvl: &str| Scope {
        view,
        owner: owner.to_string(),
        coll: coll.clone(),
        lvl: lvl.to_string(),
        sub: sub.clone(),
        tag: tag.clone(),
    };
    let private_scope = |out: &mut Vec<Scope>| {
        if c.admin {
            out.push(mk(view, &owner, "**"));
        } else if c.private_ok() {
            if view == V_COLL {
                out.push(mk(V_PRIV, &c.user_id, "**"));
            } else if view == V_REF {
                // private records referencing a record: only with access to that record
                if ref_access {
                    out.push(mk(view, &owner, "**"));
                }
            } else {
                out.push(mk(view, &owner, "**"));
            }
        }
    };
    let no_ref_access = || {
        ApiError::denied(format!(
            "You have no private access to record {owner}: only its uploader and the users it was shared with read the private records, and the records above their level, that reference it."
        ))
    };
    let mut scopes = vec![];
    // levels a reference reader with access to the referenced record may see: every one (an agent
    // key still narrows it to its max_level); anyone else: up to their own
    let top = if ref_access {
        c.agent.as_ref().and_then(|a| a.max_level).unwrap_or(99)
    } else {
        c.eff_level()
    };
    if let Some(u) = ref_user {
        // One user's records pointing to the target, as exact ranges (no per-record filtering): the user
        // themself, and whoever may read every record pointing to the target, get every level, "**" and
        // (with collection.subscription naming the user) the user's subscription records; anyone else the
        // levels up to their own, and subscription records only as the user's subscriber.
        let full = c.admin || u == c.user_id || ref_access;
        let cap = if full { c.agent.as_ref().and_then(|a| a.max_level).unwrap_or(99) } else { c.eff_level() };
        let mut levels: Vec<String> = vec![];
        match &level {
            Some(l) if l == "**" => {
                if !c.private_ok() {
                    return Err(ApiError::denied("This agent key cannot read private (**) records."));
                }
                if !full {
                    return Err(no_ref_access());
                }
                levels.push("**".into());
            }
            Some(l) => {
                if !full && l.parse::<u8>().is_ok_and(|n| n > cap) {
                    return Err(no_ref_access());
                }
                levels.push(l.clone());
            }
            None => {
                for l in super::catalog::levels(db, &coll)? {
                    if l.parse::<u8>().is_ok_and(|n| n <= cap) {
                        levels.push(l);
                    }
                }
                if full && c.private_ok() {
                    levels.push("**".into());
                }
            }
        }
        // subscription records are listed only when collection.subscription names their uploader
        let subs: Vec<&str> = if sub.is_empty() {
            vec![""]
        } else if sub == u {
            vec![u.as_str()]
        } else {
            vec![]
        };
        let mut bases = vec![];
        for l in &levels {
            for s in &subs {
                bases.push(refby_range(&owner, &u, &coll, l, s));
            }
        }
        let plan = Plan { ranges: vec![(vec![], vec![END])], dedup: None };
        return run(
            db,
            &bases,
            &plan,
            f.ascending,
            f.limit,
            f.start_key.as_deref(),
            None,
            |id, m| {
                // a tag is not part of the refby key: it is the one condition checked on the record
                if !tag.is_empty() && !m.tags.iter().any(|t| t == &tag) {
                    return Ok(false);
                }
                can_read(db, c, id, m, private_key)
            },
            render,
        );
    }

    match &level {
        Some(l) if l == "**" => {
            if !c.private_ok() {
                return Err(ApiError::denied("This agent key cannot read private (**) records."));
            }
            if view == V_REF && !ref_access && !c.admin {
                return Err(no_ref_access());
            }
            private_scope(&mut scopes);
        }
        Some(l) => {
            if view == V_REF && !c.admin && l.parse::<u8>().is_ok_and(|n| n > top) {
                return Err(no_ref_access());
            }
            scopes.push(mk(view, &owner, l))
        }
        None => {
            // only the levels this collection uses (see catalog::k_level), up to `top`
            for l in super::catalog::levels(db, &coll)? {
                if l.parse::<u8>().is_ok_and(|n| n <= top) {
                    scopes.push(mk(view, &owner, &l));
                }
            }
            private_scope(&mut scopes);
        }
    }

    // sort + ranges
    let plan = match &index {
        None => Plan { ranges: vec![full(vec![S_REC])], dedup: None },
        Some(ix) => match ix.name.as_str() {
            "$uploaded" => plan_uploaded(ix)?,
            "$updated" => plan_u64(S_UPD, ix)?,
            "$referenced_count" => plan_u64(S_REFD, ix)?,
            n if n.starts_with('$') => return Err(ApiError::invalid(format!("Unknown built-in index {n}. Use $uploaded, $updated, $referenced_count or $user_id."))),
            _ => plan_custom(ix)?,
        },
    };

    let bases: Vec<Vec<u8>> = scopes.iter().map(|s| s.bytes()).collect();
    // public: every record of the level-00 range may be read by anyone (checked above), so none is checked again, and
    // without a dedup step (which reads the meta) a record can be rendered from its bytes alone
    let raw = if public && plan.dedup.is_none() { raw } else { None };
    // a public record is still checked to be one (level 00 of this collection, not a subscription record): cheap,
    // and true of every record the level-00 range holds
    let allow = |id: &str, m: &Meta| {
        if public {
            Ok(m.level == "00" && m.collection == coll && !m.sub.is_subscription_record)
        } else {
            can_read(db, c, id, m, private_key)
        }
    };
    run(db, &bases, &plan, f.ascending, f.limit, f.start_key.as_deref(), raw, allow, render)
}

/// Scans the ranges under every base key (a scope, or a refby range), merges them in order, and
/// returns one page. A record is decoded, checked with `allow`, and only then rendered.
#[allow(clippy::too_many_arguments)]
fn run<T>(
    db: &Db,
    bases: &[Vec<u8>],
    plan: &Plan,
    asc: bool,
    limit: usize,
    cursor: Option<&[u8]>,
    mut raw: Option<&mut Raw<T>>,
    allow: impl Fn(&str, &Meta) -> ApiResult<bool>,
    render: &mut impl FnMut(&str, &Meta, &[u8]) -> T,
) -> ApiResult<Page<T>> {
    let store = &db.store;
    let snap = store.db.snapshot();
    let cf = store.cf(CF_IX);
    let mut srcs = vec![];
    for sb in bases {
        let sb = sb.clone();
        for (lo, hi) in &plan.ranges {
            let mut l = cat(&sb, lo);
            let mut h = cat(&sb, hi);
            if let Some(cur) = cursor {
                let ck = cat(&sb, cur);
                if asc {
                    let after = with(ck, &[0]);
                    if after > l {
                        l = after;
                    }
                } else if ck < h {
                    h = ck;
                }
            }
            if l >= h {
                continue;
            }
            let mut ro = ReadOptions::default();
            ro.set_snapshot(&snap);
            ro.set_iterate_lower_bound(l);
            ro.set_iterate_upper_bound(h);
            let mut it = store.db.raw_iterator_cf_opt(cf, ro);
            if asc {
                it.seek_to_first();
            } else {
                it.seek_to_last();
            }
            srcs.push((it, sb.len()));
        }
    }

    let mut out = vec![];
    let mut last: Option<Vec<u8>> = None;
    loop {
        let want = (limit - out.len()).max(16);
        let mut cand: Vec<(Vec<u8>, String)> = Vec::with_capacity(want);
        let mut exhausted = false;
        while cand.len() < want {
            let mut best: Option<usize> = None;
            for (i, (it, pl)) in srcs.iter().enumerate() {
                if !it.valid() {
                    continue;
                }
                let k = &it.key().unwrap()[*pl..];
                best = match best {
                    None => Some(i),
                    Some(b) => {
                        let bk = &srcs[b].0.key().unwrap()[srcs[b].1..];
                        if (asc && k < bk) || (!asc && k > bk) {
                            Some(i)
                        } else {
                            Some(b)
                        }
                    }
                };
            }
            let Some(b) = best else {
                exhausted = true;
                break;
            };
            let (it, pl) = &mut srcs[b];
            let key = it.key().unwrap();
            cand.push((key[*pl..].to_vec(), record_id_of(key).to_string()));
            if asc {
                it.next();
            } else {
                it.prev();
            }
        }
        for (it, _) in &srcs {
            it.status()?;
        }
        if cand.is_empty() {
            return Ok((out, last, true));
        }
        // the bodies, read in one batch and used in place (pinned), not copied. The ids go in sorted, so RocksDB
        // needs no sort of its own; the answers come back in that order and are put back in index order.
        let n = cand.len();
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_unstable_by(|&a, &b| cand[a].1.as_bytes().cmp(cand[b].1.as_bytes()));
        // under the same snapshot as the index walk, so each body is the one its index key was written with
        let mut ro = ReadOptions::default();
        ro.set_snapshot(&snap);
        let got = store.db.batched_multi_get_cf_opt(store.cf(CF_REC), order.iter().map(|&k| cand[k].1.as_bytes()), true, &ro);
        let mut bodies: Vec<_> = (0..n).map(|_| None).collect();
        for (k, b) in order.into_iter().zip(got) {
            bodies[k] = Some(b);
        }
        for (i, ((suffix, id), b)) in cand.into_iter().zip(bodies.into_iter().map(|b| b.expect("every id was read"))).enumerate() {
            let Some(bytes) = b? else { continue };
            if let Some(r) = raw.as_deref_mut() {
                if let Some(t) = r(&id, &bytes) {
                    out.push(t);
                    last = Some(suffix);
                    if out.len() >= limit {
                        let end = exhausted && i == n - 1;
                        return Ok((out, last, end));
                    }
                    continue;
                }
            }
            let Some((m, data)) = body::decode(&bytes) else { continue };
            if let Some(kind) = plan.dedup {
                let sort_part = &suffix[..suffix.len() - RECORD_ID_LEN];
                if !dedup_keep(&m, kind, &plan.ranges, sort_part, asc) {
                    continue;
                }
            }
            if !allow(&id, &m)? {
                continue;
            }
            out.push(render(&id, &m, data));
            last = Some(suffix);
            if out.len() >= limit {
                let end = exhausted && i == n - 1;
                return Ok((out, last, end));
            }
        }
        if exhausted {
            return Ok((out, last, true));
        }
    }
}

/// Admin listing: everything, or by collection / user / level.
pub fn admin_list(db: &Db, body: &Value) -> ApiResult<Value> {
    let o = obj(body)?;
    let f = fetch_opts(body, false)?;
    let coll = opt_str(o, "collection")?.map(String::from);
    let user = opt_str(o, "user_id")?.map(String::from);
    let level = o.get("access_level").filter(|v| !v.is_null()).map(parse_level).transpose()?;
    let ok = |_: &str, m: &Meta| -> ApiResult<bool> {
        Ok(coll.as_ref().map(|c| &m.collection == c).unwrap_or(true) && level.as_ref().map(|l| &m.level == l).unwrap_or(true))
    };
    // by user: the owner listing; otherwise every record, newest first by default
    let mut list = vec![];
    let mut last = None;
    let mut end = true;
    let (cf, prefix) = match &user {
        Some(u) => (CF_IX, owner_prefix(u)),
        None => (CF_REC, vec![]),
    };
    let (mut lo, mut hi) = (prefix.clone(), prefix_end(&prefix));
    if let Some(c) = &f.start_key {
        if f.ascending {
            lo = with(c.clone(), &[0]);
        } else {
            hi = c.clone();
        }
    }
    let mut err = None;
    db.store.scan(cf, &lo, &hi, f.ascending, |k, v| {
        let (id, bytes) = if cf == CF_IX {
            let id = record_id_of(k).to_string();
            match db.store.get(CF_REC, id.as_bytes()) {
                Ok(Some(b)) => (id, b),
                Ok(None) => return true,
                Err(e) => {
                    err = Some(e);
                    return false;
                }
            }
        } else {
            (String::from_utf8_lossy(k).into_owned(), v.to_vec())
        };
        let Some((m, j)) = record_from_bytes(&id, &bytes) else { return true };
        if !matches!(ok(&id, &m), Ok(true)) {
            return true;
        }
        if list.len() >= f.limit {
            end = false;
            return false;
        }
        list.push(j);
        last = Some(k.to_vec());
        true
    })?;
    if let Some(e) = err {
        return Err(e);
    }
    Ok(page(list, last, end))
}

pub fn record_json_by_id(db: &Db, id: &str) -> ApiResult<Value> {
    let (m, d) = db.load_record(id)?.ok_or_else(|| ApiError::not_found(format!("Record {id} does not exist.")))?;
    Ok(json!(super::json::record_json(id, &m, &d)))
}
