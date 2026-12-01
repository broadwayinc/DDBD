//! JSON shapes and small parsing helpers.

use crate::codec::body::{Meta, Restriction};
use crate::codec::keys::Val;
use crate::codec::meta_ref::{AgentRef, MetaRef, ValRef};
use crate::error::{ApiError, ApiResult};
#[cfg(test)]
use serde::Serialize;
use serde_json::{json, Map, Value};

pub fn record_json(id: &str, m: &Meta, data: &[u8]) -> Value {
    let data: Value = if data.is_empty() { Value::Null } else { serde_json::from_slice(data).unwrap_or(Value::Null) };
    json!({
        "record_id": id,
        "user_id": m.user_id,
        "agent": m.agent,
        "collection": {
            "name": m.collection,
            "access_level": m.level,
            "subscription": {
                "is_subscription_record": m.sub.is_subscription_record,
                "upload_to_feed": m.sub.upload_to_feed,
                "notify_subscribers": m.sub.notify_subscribers,
                "feed_referencing_records": m.sub.feed_referencing_records,
                "notify_referencing_records": m.sub.notify_referencing_records,
            }
        },
        "index": m.index.iter().map(|(n, v)| json!({"name": n, "value": v.to_json()})).collect::<Vec<_>>(),
        "tags": m.tags,
        "reference": m.reference,
        "unique_id": m.unique_id,
        "source": {
            "referencing_limit": m.source.referencing_limit,
            "prevent_multiple_referencing": m.source.prevent_multiple_referencing,
            "can_remove_referencing_records": m.source.can_remove_referencing_records,
            "can_modify_referencing_records": m.source.can_modify_referencing_records,
            "only_granted_can_reference": m.source.only_granted_can_reference,
            "allow_granted_to_grant_others": m.source.allow_granted_to_grant_others,
            "referencing_index_restrictions": m.source.referencing_index_restrictions.iter().map(restriction_json).collect::<Vec<_>>(),
        },
        "readonly": m.readonly,
        "referenced_count": m.referenced_count,
        "uploaded": m.uploaded,
        "updated": m.updated,
        "updated_by": m.updated_by,
        "ip": m.ip,
        "data": data,
    })
}

// The same record as `record_json`, written straight to JSON text: no JSON tree is built, and the stored
// data (JSON text written by serde_json) is copied as it is. Fields are listed in the order serde_json
// writes the keys of `record_json`'s objects (sorted), so both give the same text.

#[cfg(test)]
#[derive(Serialize)]
struct RecordOut<'a> {
    agent: &'a Option<crate::codec::body::AgentTag>,
    collection: CollectionOut<'a>,
    data: Option<&'a serde_json::value::RawValue>,
    index: Vec<IndexOut<'a>>,
    ip: &'a str,
    readonly: bool,
    record_id: &'a str,
    reference: &'a Option<String>,
    referenced_count: u64,
    source: SourceOut<'a>,
    tags: &'a [String],
    unique_id: &'a Option<String>,
    updated: u64,
    updated_by: &'a Option<String>,
    uploaded: u64,
    user_id: &'a str,
}

#[cfg(test)]
#[derive(Serialize)]
struct CollectionOut<'a> {
    access_level: &'a str,
    name: &'a str,
    subscription: SubscriptionOut,
}

#[cfg(test)]
#[derive(Serialize)]
struct SubscriptionOut {
    feed_referencing_records: bool,
    is_subscription_record: bool,
    notify_referencing_records: bool,
    notify_subscribers: bool,
    upload_to_feed: bool,
}

#[cfg(test)]
#[derive(Serialize)]
struct IndexOut<'a> {
    name: &'a str,
    value: ValOut<'a>,
}

/// An index value written as `Val::to_json` would give it (whole numbers below 2^53 as integers), without building
/// a JSON value first.
#[cfg(test)]
struct ValOut<'a>(&'a Val);

#[cfg(test)]
impl Serialize for ValOut<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Val::Bool(b) => s.serialize_bool(*b),
            Val::Num(n) if n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 => s.serialize_i64(*n as i64),
            Val::Num(n) if n.is_finite() => s.serialize_f64(*n),
            Val::Num(_) => s.serialize_unit(),
            Val::Str(t) => s.serialize_str(t),
        }
    }
}

#[cfg(test)]
#[derive(Serialize)]
struct SourceOut<'a> {
    allow_granted_to_grant_others: bool,
    can_modify_referencing_records: bool,
    can_remove_referencing_records: bool,
    only_granted_can_reference: bool,
    prevent_multiple_referencing: bool,
    referencing_index_restrictions: Vec<RestrictionOut<'a>>,
    referencing_limit: Option<u64>,
}

#[cfg(test)]
#[derive(Serialize)]
struct RestrictionOut<'a> {
    condition: &'a Option<String>,
    name: &'a str,
    range: Option<ValOut<'a>>,
    value: Option<ValOut<'a>>,
}

/// A JSON string, escaped exactly as serde_json escapes it (control characters, `"` and `\\`); text with nothing to
/// escape, the usual case, is copied as it is.
#[inline]
fn put_str(out: &mut Vec<u8>, s: &str) {
    if s.bytes().all(|b| b >= 0x20 && b != b'"' && b != b'\\') {
        out.reserve(s.len() + 2);
        out.push(b'"');
        out.extend_from_slice(s.as_bytes());
        out.push(b'"');
    } else {
        serde_json::to_writer(&mut *out, s).expect("a string encodes");
    }
}

#[inline]
fn put_bool(out: &mut Vec<u8>, b: bool) {
    out.extend_from_slice(if b { b"true" } else { b"false" });
}

#[inline]
fn put_u64(out: &mut Vec<u8>, n: u64) {
    serde_json::to_writer(&mut *out, &n).expect("a number encodes");
}

/// An index value, as `ValOut` serializes it (whole numbers below 2^53 as integers, other finite numbers as they
/// are, the rest null).
fn put_val(out: &mut Vec<u8>, v: ValRef) {
    match v {
        ValRef::Str(t) => put_str(out, t),
        ValRef::Bool(b) => put_bool(out, b),
        ValRef::Num(n) if n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 => {
            serde_json::to_writer(&mut *out, &(n as i64)).expect("a number encodes")
        }
        ValRef::Num(n) if n.is_finite() => serde_json::to_writer(&mut *out, &n).expect("a number encodes"),
        ValRef::Num(_) => out.extend_from_slice(b"null"),
    }
}

fn put_opt_val(out: &mut Vec<u8>, v: Option<ValRef>) {
    match v {
        Some(v) => put_val(out, v),
        None => out.extend_from_slice(b"null"),
    }
}

fn put_opt(out: &mut Vec<u8>, s: Option<&str>) {
    match s {
        Some(s) => put_str(out, s),
        None => out.extend_from_slice(b"null"),
    }
}

/// What `write_record_json` reads from a record's meta: the stored `Meta`, or the same meta read in place
/// (`meta_ref::MetaRef`, for answers that check no access).
pub trait RecordView {
    fn agent(&self) -> Option<AgentRef<'_>>;
    fn level(&self) -> &str;
    fn collection(&self) -> &str;
    /// feed_referencing_records, is_subscription_record, notify_referencing_records, notify_subscribers, upload_to_feed
    fn sub(&self) -> [bool; 5];
    fn index(&self) -> impl Iterator<Item = (&str, ValRef<'_>)>;
    fn ip(&self) -> &str;
    fn readonly(&self) -> bool;
    fn reference(&self) -> Option<&str>;
    fn referenced_count(&self) -> u64;
    /// allow_granted_to_grant_others, can_modify_referencing_records, can_remove_referencing_records,
    /// only_granted_can_reference, prevent_multiple_referencing
    fn source_flags(&self) -> [bool; 5];
    /// (condition, name, range, value)
    fn restrictions(&self) -> impl Iterator<Item = (Option<&str>, &str, Option<ValRef<'_>>, Option<ValRef<'_>>)>;
    fn referencing_limit(&self) -> Option<u64>;
    fn tags(&self) -> impl Iterator<Item = &str>;
    fn unique_id(&self) -> Option<&str>;
    fn updated(&self) -> u64;
    fn updated_by(&self) -> Option<&str>;
    fn uploaded(&self) -> u64;
    fn user_id(&self) -> &str;
}

impl RecordView for Meta {
    fn agent(&self) -> Option<AgentRef<'_>> {
        self.agent.as_ref().map(|a| match a {
            crate::codec::body::AgentTag::Key { key_id, name } => AgentRef::Key { key_id, name },
            crate::codec::body::AgentTag::Name(n) => AgentRef::Name(n),
        })
    }
    fn level(&self) -> &str {
        &self.level
    }
    fn collection(&self) -> &str {
        &self.collection
    }
    fn sub(&self) -> [bool; 5] {
        let s = &self.sub;
        [s.feed_referencing_records, s.is_subscription_record, s.notify_referencing_records, s.notify_subscribers, s.upload_to_feed]
    }
    fn index(&self) -> impl Iterator<Item = (&str, ValRef<'_>)> {
        self.index.iter().map(|(n, v)| (n.as_str(), ValRef::of(v)))
    }
    fn ip(&self) -> &str {
        &self.ip
    }
    fn readonly(&self) -> bool {
        self.readonly
    }
    fn reference(&self) -> Option<&str> {
        self.reference.as_deref()
    }
    fn referenced_count(&self) -> u64 {
        self.referenced_count
    }
    fn source_flags(&self) -> [bool; 5] {
        let s = &self.source;
        [s.allow_granted_to_grant_others, s.can_modify_referencing_records, s.can_remove_referencing_records, s.only_granted_can_reference, s.prevent_multiple_referencing]
    }
    fn restrictions(&self) -> impl Iterator<Item = (Option<&str>, &str, Option<ValRef<'_>>, Option<ValRef<'_>>)> {
        self.source.referencing_index_restrictions.iter().map(|r| (r.condition.as_deref(), r.name.as_str(), r.range.as_ref().map(ValRef::of), r.value.as_ref().map(ValRef::of)))
    }
    fn referencing_limit(&self) -> Option<u64> {
        self.source.referencing_limit
    }
    fn tags(&self) -> impl Iterator<Item = &str> {
        self.tags.iter().map(String::as_str)
    }
    fn unique_id(&self) -> Option<&str> {
        self.unique_id.as_deref()
    }
    fn updated(&self) -> u64 {
        self.updated
    }
    fn updated_by(&self) -> Option<&str> {
        self.updated_by.as_deref()
    }
    fn uploaded(&self) -> u64 {
        self.uploaded
    }
    fn user_id(&self) -> &str {
        &self.user_id
    }
}

impl RecordView for MetaRef<'_> {
    fn agent(&self) -> Option<AgentRef<'_>> {
        self.agent
    }
    fn level(&self) -> &str {
        self.level
    }
    fn collection(&self) -> &str {
        self.collection
    }
    fn sub(&self) -> [bool; 5] {
        let s = &self.sub;
        [s.feed_referencing_records, s.is_subscription_record, s.notify_referencing_records, s.notify_subscribers, s.upload_to_feed]
    }
    fn index(&self) -> impl Iterator<Item = (&str, ValRef<'_>)> {
        self.index.iter().map(|(n, v)| (*n, *v))
    }
    fn ip(&self) -> &str {
        self.ip
    }
    fn readonly(&self) -> bool {
        self.readonly
    }
    fn reference(&self) -> Option<&str> {
        self.reference
    }
    fn referenced_count(&self) -> u64 {
        self.referenced_count
    }
    fn source_flags(&self) -> [bool; 5] {
        let s = &self.source;
        [s.allow_granted_to_grant_others, s.can_modify_referencing_records, s.can_remove_referencing_records, s.only_granted_can_reference, s.prevent_multiple_referencing]
    }
    fn restrictions(&self) -> impl Iterator<Item = (Option<&str>, &str, Option<ValRef<'_>>, Option<ValRef<'_>>)> {
        self.source.referencing_index_restrictions.iter().map(|r| (r.condition, r.name, r.range, r.value))
    }
    fn referencing_limit(&self) -> Option<u64> {
        self.source.referencing_limit
    }
    fn tags(&self) -> impl Iterator<Item = &str> {
        self.tags.iter().copied()
    }
    fn unique_id(&self) -> Option<&str> {
        self.unique_id
    }
    fn updated(&self) -> u64 {
        self.updated
    }
    fn updated_by(&self) -> Option<&str> {
        self.updated_by
    }
    fn uploaded(&self) -> u64 {
        self.uploaded
    }
    fn user_id(&self) -> &str {
        self.user_id
    }
}

/// Appends the record's JSON text (the same text `record_json` serializes to) to `out`. Written field by field, with
/// the keys as fixed text, in the order and form serde_json gives `RecordOut` (the tests below hold the two equal).
/// The data is DDBD's own compact JSON (written with serde_json when the record was saved), so it is copied, not
/// parsed again.
#[cfg(test)]
pub fn write_record_json(out: &mut Vec<u8>, id: &str, m: &impl RecordView, data: &[u8]) {
    write_record(out, id, m, data, false);
}

/// `write_record_json`, or with `anonymous` the answer for a reader with no account (a public query sent without a
/// token): the same fields, but `ip` is null and the agent that wrote the record is given by its name alone (the
/// form records written before key ids were kept already have), without its key id.
pub fn write_record(out: &mut Vec<u8>, id: &str, m: &impl RecordView, data: &[u8], anonymous: bool) {
    out.reserve(640 + data.len());
    out.extend_from_slice(b"{\"agent\":");
    match m.agent() {
        None => out.extend_from_slice(b"null"),
        Some(AgentRef::Name(n)) => put_str(out, n),
        Some(AgentRef::Key { name, .. }) if anonymous => put_str(out, name),
        Some(AgentRef::Key { key_id, name }) => {
            out.extend_from_slice(b"{\"key_id\":");
            put_str(out, key_id);
            out.extend_from_slice(b",\"name\":");
            put_str(out, name);
            out.push(b'}');
        }
    }
    out.extend_from_slice(b",\"collection\":{\"access_level\":");
    put_str(out, m.level());
    out.extend_from_slice(b",\"name\":");
    put_str(out, m.collection());
    let [feed, is_sub, notify_ref, notify_subs, to_feed] = m.sub();
    out.extend_from_slice(b",\"subscription\":{\"feed_referencing_records\":");
    put_bool(out, feed);
    out.extend_from_slice(b",\"is_subscription_record\":");
    put_bool(out, is_sub);
    out.extend_from_slice(b",\"notify_referencing_records\":");
    put_bool(out, notify_ref);
    out.extend_from_slice(b",\"notify_subscribers\":");
    put_bool(out, notify_subs);
    out.extend_from_slice(b",\"upload_to_feed\":");
    put_bool(out, to_feed);
    out.extend_from_slice(b"}},\"data\":");
    out.extend_from_slice(if data.is_empty() { b"null" } else { data });
    out.extend_from_slice(b",\"index\":[");
    for (i, (n, v)) in m.index().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        out.extend_from_slice(b"{\"name\":");
        put_str(out, n);
        out.extend_from_slice(b",\"value\":");
        put_val(out, v);
        out.push(b'}');
    }
    out.extend_from_slice(b"],\"ip\":");
    if anonymous {
        out.extend_from_slice(b"null");
    } else {
        put_str(out, m.ip());
    }
    out.extend_from_slice(b",\"readonly\":");
    put_bool(out, m.readonly());
    out.extend_from_slice(b",\"record_id\":");
    put_str(out, id);
    out.extend_from_slice(b",\"reference\":");
    put_opt(out, m.reference());
    out.extend_from_slice(b",\"referenced_count\":");
    put_u64(out, m.referenced_count());
    let [grant_others, can_modify, can_remove, only_granted, prevent_multiple] = m.source_flags();
    out.extend_from_slice(b",\"source\":{\"allow_granted_to_grant_others\":");
    put_bool(out, grant_others);
    out.extend_from_slice(b",\"can_modify_referencing_records\":");
    put_bool(out, can_modify);
    out.extend_from_slice(b",\"can_remove_referencing_records\":");
    put_bool(out, can_remove);
    out.extend_from_slice(b",\"only_granted_can_reference\":");
    put_bool(out, only_granted);
    out.extend_from_slice(b",\"prevent_multiple_referencing\":");
    put_bool(out, prevent_multiple);
    out.extend_from_slice(b",\"referencing_index_restrictions\":[");
    for (i, (condition, name, range, value)) in m.restrictions().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        out.extend_from_slice(b"{\"condition\":");
        put_opt(out, condition);
        out.extend_from_slice(b",\"name\":");
        put_str(out, name);
        out.extend_from_slice(b",\"range\":");
        put_opt_val(out, range);
        out.extend_from_slice(b",\"value\":");
        put_opt_val(out, value);
        out.push(b'}');
    }
    out.extend_from_slice(b"],\"referencing_limit\":");
    match m.referencing_limit() {
        Some(n) => put_u64(out, n),
        None => out.extend_from_slice(b"null"),
    }
    out.extend_from_slice(b"},\"tags\":[");
    for (i, t) in m.tags().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        put_str(out, t);
    }
    out.extend_from_slice(b"],\"unique_id\":");
    put_opt(out, m.unique_id());
    out.extend_from_slice(b",\"updated\":");
    put_u64(out, m.updated());
    out.extend_from_slice(b",\"updated_by\":");
    put_opt(out, m.updated_by());
    out.extend_from_slice(b",\"uploaded\":");
    put_u64(out, m.uploaded());
    out.extend_from_slice(b",\"user_id\":");
    put_str(out, m.user_id());
    out.push(b'}');
}

/// The serde form `write_record_json` writes by hand (kept for the test that holds the two equal).
#[cfg(test)]
pub fn write_record_json_serde(out: &mut Vec<u8>, id: &str, m: &Meta, data: &[u8]) {
    let data = if data.is_empty() { None } else { serde_json::from_slice::<&serde_json::value::RawValue>(data).ok() };
    let rec = RecordOut {
        agent: &m.agent,
        collection: CollectionOut {
            access_level: &m.level,
            name: &m.collection,
            subscription: SubscriptionOut {
                feed_referencing_records: m.sub.feed_referencing_records,
                is_subscription_record: m.sub.is_subscription_record,
                notify_referencing_records: m.sub.notify_referencing_records,
                notify_subscribers: m.sub.notify_subscribers,
                upload_to_feed: m.sub.upload_to_feed,
            },
        },
        data,
        index: m.index.iter().map(|(n, v)| IndexOut { name: n, value: ValOut(v) }).collect(),
        ip: &m.ip,
        readonly: m.readonly,
        record_id: id,
        reference: &m.reference,
        referenced_count: m.referenced_count,
        source: SourceOut {
            allow_granted_to_grant_others: m.source.allow_granted_to_grant_others,
            can_modify_referencing_records: m.source.can_modify_referencing_records,
            can_remove_referencing_records: m.source.can_remove_referencing_records,
            only_granted_can_reference: m.source.only_granted_can_reference,
            prevent_multiple_referencing: m.source.prevent_multiple_referencing,
            referencing_index_restrictions: m
                .source
                .referencing_index_restrictions
                .iter()
                .map(|r| RestrictionOut {
                    condition: &r.condition,
                    name: &r.name,
                    range: r.range.as_ref().map(ValOut),
                    value: r.value.as_ref().map(ValOut),
                })
                .collect(),
            referencing_limit: m.source.referencing_limit,
        },
        tags: &m.tags,
        unique_id: &m.unique_id,
        updated: m.updated,
        updated_by: &m.updated_by,
        uploaded: m.uploaded,
        user_id: &m.user_id,
    };
    serde_json::to_writer(out, &rec).expect("a record encodes");
}

fn restriction_json(r: &Restriction) -> Value {
    json!({
        "name": r.name,
        "value": r.value.as_ref().map(|v| v.to_json()),
        "range": r.range.as_ref().map(|v| v.to_json()),
        "condition": r.condition,
    })
}

/// Refuses keys that are not in `allowed`, so a misplaced setting is never silently ignored.
pub fn only_keys(o: &Map<String, Value>, what: &str, allowed: &[&str]) -> ApiResult<()> {
    for k in o.keys() {
        if !allowed.contains(&k.as_str()) {
            let hint = match (what, k.as_str()) {
                ("config", "access_level" | "subscription") => format!(" Put it inside collection: {{\"collection\": {{\"name\": ..., \"{k}\": ...}}}}."),
                _ => String::new(),
            };
            return Err(ApiError::invalid(format!("Unknown {what} key \"{k}\". Allowed: {}.{hint}", allowed.join(", "))));
        }
    }
    Ok(())
}

/// `query_of` without the copy: the query object as it is in the body, with the same checks and messages.
pub fn query_ref<'a>(body: &'a Value, required: bool) -> ApiResult<std::borrow::Cow<'a, Value>> {
    let o = obj(body)?;
    if let Some(k) = o.keys().find(|k| *k != "query" && *k != "fetch") {
        return Err(ApiError::invalid(format!("Unknown key \"{k}\". The body is {{\"query\": {{...}}, \"fetch\": {{...}}}}; query fields go inside query.")));
    }
    match o.get("query") {
        Some(q @ Value::Object(_)) => Ok(std::borrow::Cow::Borrowed(q)),
        _ => query_of(body, required).map(std::borrow::Cow::Owned),
    }
}

/// The `query` of a `{query, fetch}` body. Query fields belong inside `query`; any other top-level key is refused.
/// Without `query`: an empty query when `required` is false, an error otherwise.
pub fn query_of(body: &Value, required: bool) -> ApiResult<Value> {
    let o = obj(body)?;
    if let Some(k) = o.keys().find(|k| *k != "query" && *k != "fetch") {
        return Err(ApiError::invalid(format!("Unknown key \"{k}\". The body is {{\"query\": {{...}}, \"fetch\": {{...}}}}; query fields go inside query.")));
    }
    match o.get("query") {
        Some(Value::Object(_)) => Ok(o["query"].clone()),
        None | Some(Value::Null) if !required => Ok(Value::Object(Map::new())),
        None | Some(Value::Null) => Err(ApiError::invalid("query is required: {\"query\": {\"collection\": ...}}.")),
        Some(_) => Err(ApiError::invalid("query must be an object.")),
    }
}

pub fn obj(v: &Value) -> ApiResult<&Map<String, Value>> {
    v.as_object().ok_or_else(|| ApiError::invalid("The request body must be a JSON object."))
}

pub fn opt_str<'a>(o: &'a Map<String, Value>, k: &str) -> ApiResult<Option<&'a str>> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(ApiError::invalid(format!("\"{k}\" must be a string."))),
    }
}

pub fn req_str<'a>(o: &'a Map<String, Value>, k: &str) -> ApiResult<&'a str> {
    opt_str(o, k)?.ok_or_else(|| ApiError::invalid(format!("\"{k}\" is required.")))
}

pub fn opt_bool(o: &Map<String, Value>, k: &str) -> ApiResult<Option<bool>> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(ApiError::invalid(format!("\"{k}\" must be true or false."))),
    }
}

pub fn opt_u64(o: &Map<String, Value>, k: &str) -> ApiResult<Option<u64>> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| ApiError::invalid(format!("\"{k}\" must be a whole number 0 or more."))),
    }
}

/// A string or a list of strings.
pub fn str_list(v: &Value, what: &str) -> ApiResult<Vec<String>> {
    match v {
        Value::String(s) => Ok(vec![s.clone()]),
        Value::Array(a) => a
            .iter()
            .map(|x| x.as_str().map(String::from).ok_or_else(|| ApiError::invalid(format!("Every {what} must be a string."))))
            .collect(),
        _ => Err(ApiError::invalid(format!("{what} must be a string or a list of strings."))),
    }
}

/// JSON value -> index value. Numbers must be finite.
pub fn to_val(v: &Value, what: &str) -> ApiResult<Val> {
    match v {
        Value::Bool(b) => Ok(Val::Bool(*b)),
        Value::Number(n) => {
            let f = n.as_f64().filter(|f| f.is_finite()).ok_or_else(|| ApiError::invalid(format!("{what} is not a usable number.")))?;
            Ok(Val::Num(f))
        }
        Value::String(s) => Ok(Val::Str(crate::codec::text::clean_value(s)?)),
        _ => Err(ApiError::invalid(format!("{what} must be a string, a number or true/false."))),
    }
}

/// `{query, fetch}` paging options.
pub struct Fetch {
    pub limit: usize,
    pub ascending: bool,
    pub start_key: Option<Vec<u8>>,
}

pub fn fetch_opts(body: &Value, default_asc: bool) -> ApiResult<Fetch> {
    use base64::Engine;
    // read in place, not copied
    let f = body.get("fetch").unwrap_or(&Value::Null);
    let limit = match f.get("limit") {
        None | Some(Value::Null) => 50,
        Some(v) => v.as_u64().filter(|n| (1..=1000).contains(n)).ok_or_else(|| ApiError::invalid("fetch.limit must be 1 to 1000."))? as usize,
    };
    let ascending = f.get("ascending").and_then(Value::as_bool).unwrap_or(default_asc);
    let start_key = match f.get("start_key") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s == "end" => None,
        Some(Value::String(s)) => Some(
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(s)
                .map_err(|_| ApiError::invalid("fetch.start_key is not one DDBD gave out."))?,
        ),
        Some(_) => return Err(ApiError::invalid("fetch.start_key must be a string.")),
    };
    Ok(Fetch { limit, ascending, start_key })
}

fn start_key(cursor: &Option<Vec<u8>>, end: bool) -> String {
    use base64::Engine;
    match (cursor, end) {
        (Some(c), false) => base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(c),
        _ => "end".into(),
    }
}

/// One page of results. The list moves into the answer as it is (json! would copy every record in it).
pub fn page(list: Vec<Value>, cursor: Option<Vec<u8>>, end: bool) -> Value {
    let mut o = Map::new();
    o.insert("end_of_list".into(), Value::Bool(end));
    o.insert("list".into(), Value::Array(list));
    o.insert("start_key".into(), Value::String(start_key(&cursor, end)));
    Value::Object(o)
}

/// The same page as `page`, written as JSON text from records already written by `write_record_json`.
/// One page as JSON text, from the records already written one after another, separated by commas (`items`).
pub fn page_bytes_joined(items: &[u8], cursor: Option<Vec<u8>>, end: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(96 + items.len());
    out.extend_from_slice(if end { b"{\"end_of_list\":true,\"list\":[" } else { b"{\"end_of_list\":false,\"list\":[" });
    out.extend_from_slice(items);
    out.extend_from_slice(b"],\"start_key\":");
    serde_json::to_writer(&mut out, &start_key(&cursor, end)).expect("a string encodes");
    out.push(b'}');
    out
}

/// The page from records written one by one (kept for the test of `page_bytes_joined`).
#[cfg(test)]
pub fn page_bytes(list: Vec<Vec<u8>>, cursor: Option<Vec<u8>>, end: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(64 + list.iter().map(|r| r.len() + 1).sum::<usize>());
    out.extend_from_slice(if end { b"{\"end_of_list\":true,\"list\":[" } else { b"{\"end_of_list\":false,\"list\":[" });
    for (i, r) in list.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        out.extend_from_slice(r);
    }
    out.extend_from_slice(b"],\"start_key\":");
    serde_json::to_writer(&mut out, &start_key(&cursor, end)).expect("a string encodes");
    out.push(b'}');
    out
}

#[cfg(test)]
mod writer_tests {
    use super::*;
    use crate::codec::body::{AgentTag, Restriction};

    fn metas() -> Vec<Meta> {
        let texts = ["", "plain", "quote \" back \\ slash", "ctl \u{1} \u{1f} \n \t \r", "del \u{7f}", "한글 ünïcödé 🎉", "/slash/", "\u{2028}\u{2029}"];
        let nums = [0.0, -0.0, 1.0, -7.0, 0.5, -1.25, 1e300, -1e-300, 9_007_199_254_740_991.0, 9_007_199_254_740_992.0, 1e16, f64::NAN, f64::INFINITY];
        let mut out = vec![Meta::default()];
        for (i, t) in texts.iter().enumerate() {
            let mut m = Meta::default();
            m.user_id = t.to_string();
            m.collection = format!("c{t}");
            m.level = if i % 2 == 0 { "05".into() } else { "**".into() };
            m.ip = t.to_string();
            m.tags = vec![t.to_string(), "x".into()];
            m.reference = if i % 3 == 0 { None } else { Some(t.to_string()) };
            m.unique_id = if i % 2 == 0 { Some(format!("u{t}")) } else { None };
            m.updated_by = if i % 4 == 1 { Some(t.to_string()) } else { None };
            m.agent = match i % 3 {
                0 => None,
                1 => Some(AgentTag::Name(t.to_string())),
                _ => Some(AgentTag::Key { key_id: format!("k{t}"), name: t.to_string() }),
            };
            m.readonly = i % 2 == 1;
            m.uploaded = 1_796_000_000_000 + i as u64;
            m.updated = u64::MAX - i as u64;
            m.referenced_count = i as u64;
            m.sub.is_subscription_record = i % 2 == 0;
            m.sub.upload_to_feed = i % 3 == 0;
            m.sub.notify_subscribers = i % 4 == 0;
            m.sub.feed_referencing_records = i % 5 == 0;
            m.sub.notify_referencing_records = i % 6 == 0;
            m.index = nums.iter().map(|n| (format!("n{t}"), Val::Num(*n))).collect();
            m.index.push((t.to_string(), Val::Str(t.to_string())));
            m.index.push(("b".into(), Val::Bool(i % 2 == 0)));
            m.source.referencing_limit = if i % 2 == 0 { Some(i as u64 * 1000) } else { None };
            m.source.prevent_multiple_referencing = i % 2 == 0;
            m.source.can_remove_referencing_records = i % 3 == 0;
            m.source.can_modify_referencing_records = i % 4 == 0;
            m.source.only_granted_can_reference = i % 5 == 0;
            m.source.allow_granted_to_grant_others = i % 6 == 0;
            m.source.referencing_index_restrictions = vec![
                Restriction { name: t.to_string(), value: Some(Val::Num(nums[i % nums.len()])), range: Some(Val::Str(t.to_string())), condition: Some(format!(">{t}")) },
                Restriction { name: "r".into(), value: None, range: None, condition: None },
                Restriction { name: "q".into(), value: Some(Val::Bool(true)), range: Some(Val::Num(-3.5)), condition: None },
            ];
            out.push(m);
        }
        out
    }

    #[test]
    fn hand_written_record_json_equals_serde() {
        let datas: [&[u8]; 6] = [b"", b"null", b"{\"a\":1,\"b\":[true,null,\"x\\\"y\"]}", b"\"text\"", b"12.5", b"[]"];
        let mut n = 0;
        for m in metas() {
            for d in datas {
                for id in ["", "VcUS8hpq9y9TN5sf", "id \" \\ \u{3}"] {
                    let (mut a, mut b) = (Vec::new(), Vec::new());
                    write_record_json(&mut a, id, &m, d);
                    write_record_json_serde(&mut b, id, &m, d);
                    assert_eq!(String::from_utf8_lossy(&a), String::from_utf8_lossy(&b));
                    n += 1;
                }
            }
        }
        assert!(n > 100);
    }

    #[test]
    fn meta_read_in_place_writes_the_same_answer() {
        let datas: [&[u8]; 3] = [b"", b"null", b"{\"a\":1,\"b\":[true,null,\"x\\\"y\"]}"];
        let mut n = 0;
        for mut m in metas() {
            for note in [None, Some(crate::codec::body::Notification { title: "t \"x\"".into(), body: "한글".into() })] {
                m.notification = note;
                m.referenced_count_indexed = 7;
                for d in datas {
                    let stored = crate::codec::body::encode(&m, d);
                    let (owned, od) = crate::codec::body::decode(&stored).expect("decodes");
                    let (borrowed, bd) = crate::codec::meta_ref::decode_ref(&stored).expect("reads in place");
                    assert_eq!(od, bd);
                    let (mut a, mut b) = (Vec::new(), Vec::new());
                    write_record_json(&mut a, "VcUS8hpq9y9TN5sf", &owned, od);
                    write_record_json(&mut b, "VcUS8hpq9y9TN5sf", &borrowed, bd);
                    assert_eq!(String::from_utf8_lossy(&a), String::from_utf8_lossy(&b));
                    n += 1;
                }
            }
        }
        assert!(n > 40);
    }

    #[test]
    fn meta_read_in_place_refuses_what_decode_refuses() {
        // a meta missing a required field, or with a wrong type, is read by neither
        for bad in [
            serde_json::json!({"user_id": "u"}),
            serde_json::json!({"user_id": 5, "collection": "c"}),
        ] {
            let m = rmp_serde::to_vec_named(&bad).unwrap();
            let mut stored = (m.len() as u32).to_be_bytes().to_vec();
            stored.extend_from_slice(&m);
            assert!(crate::codec::body::decode(&stored).is_none());
            assert!(crate::codec::meta_ref::decode_ref(&stored).is_none());
        }
        assert!(crate::codec::meta_ref::decode_ref(b"\x00\x00").is_none());
    }

    /// A hand-made MessagePack meta, for encodings `to_vec_named` does not write but `Meta`'s decoder takes.
    struct Mp(Vec<u8>);
    impl Mp {
        fn map(&mut self, n: u8) -> &mut Self {
            // a fixmap holds up to 15 entries; past that, map 16
            if n < 16 {
                self.0.push(0x80 | n);
            } else {
                self.0.extend_from_slice(&[0xde, 0, n]);
            }
            self
        }
        fn arr(&mut self, n: u8) -> &mut Self {
            assert!(n < 16);
            self.0.push(0x90 | n);
            self
        }
        fn s(&mut self, t: &str) -> &mut Self {
            self.0.push(0xd9);
            self.0.push(t.len() as u8);
            self.0.extend_from_slice(t.as_bytes());
            self
        }
        fn bin(&mut self, t: &str) -> &mut Self {
            self.0.push(0xc4);
            self.0.push(t.len() as u8);
            self.0.extend_from_slice(t.as_bytes());
            self
        }
        fn raw(&mut self, b: &[u8]) -> &mut Self {
            self.0.extend_from_slice(b);
            self
        }
        fn stored(&self) -> Vec<u8> {
            let mut out = (self.0.len() as u32).to_be_bytes().to_vec();
            out.extend_from_slice(&self.0);
            out.extend_from_slice(b"{\"x\":1}");
            out
        }
    }

    /// 17 entries after `user_id`: the required fields, with text stored as bin, numbers as ints and f32, and unknown
    /// fields.
    fn odd_meta(m: &mut Mp, extra: impl Fn(&mut Mp)) {
        m.s("agent").map(2).bin("key_id").s("k1").s("name").bin("bot \"1\"");
        m.s("collection").bin("items").s("level").s("00");
        m.s("sub").map(2).s("upload_to_feed").raw(&[0xc3]).s("zzz").arr(2).raw(&[0x01, 0xc0]);
        m.s("index").arr(5);
        m.arr(2).s("a").raw(&[0x05]); // positive fixint
        m.arr(2).s("b").raw(&[0xd0, 0xfb]); // int8 -5
        m.arr(2).s("c").raw(&[0xca, 0x3f, 0xc0, 0x00, 0x00]); // f32 1.5
        m.arr(2).s("d").raw(&[0xcf, 0, 0x20, 0, 0, 0, 0, 0, 1]); // u64 above 2^53
        m.arr(2).bin("e").bin("text \u{1} 한글");
        m.s("tags").arr(2).s("A").bin("B");
        m.s("reference").raw(&[0xc0]).s("unique_id").bin("u-1");
        m.s("source").map(3).s("referencing_limit").raw(&[0xcd, 0x01, 0x00]).s("referencing_index_restrictions").arr(1);
        m.map(3).bin("name").s("r").s("value").raw(&[0xd3, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]).s("condition").raw(&[0xc0]);
        m.s("unknown_source_key").map(1).s("q").arr(0);
        m.s("readonly").raw(&[0xc2]).s("uploaded").raw(&[0xce, 0x6b, 0x0d, 0x8f, 0x00]).s("updated").raw(&[0xd2, 0, 0, 0, 7]);
        m.s("referenced_count").raw(&[0x00]).s("referenced_count_indexed").raw(&[0x00]);
        m.s("ip").bin("127.0.0.1").s("notification").map(2).s("title").s("t").s("body").bin("b");
        m.s("some_future_field").map(1).s("x").raw(&[0xcb, 0x40, 0x09, 0x21, 0xfb, 0x54, 0x44, 0x2d, 0x18]);
        extra(m);
    }

    #[test]
    fn meta_read_in_place_takes_what_decode_takes() {
        // 19 entries: user_id, the 17 in odd_meta, and one more from `extra`
        let mut m = Mp(vec![]);
        m.map(19).s("user_id").s("u1");
        odd_meta(&mut m, |m| {
            m.s("updated_by").raw(&[0xc0]);
        });
        let stored = m.stored();
        let (owned, od) = crate::codec::body::decode(&stored).expect("Meta's decoder takes it");
        let (borrowed, bd) = crate::codec::meta_ref::decode_ref(&stored).expect("read in place too");
        let (mut a, mut b) = (Vec::new(), Vec::new());
        write_record_json(&mut a, "id1", &owned, od);
        write_record_json(&mut b, "id1", &borrowed, bd);
        assert_eq!(String::from_utf8_lossy(&a), String::from_utf8_lossy(&b));
    }

    #[test]
    fn meta_read_in_place_gives_up_on_the_rest() {
        // a repeated field
        let mut m = Mp(vec![]);
        m.map(19).s("user_id").s("u1");
        odd_meta(&mut m, |m| {
            m.s("user_id").s("u2");
        });
        assert!(crate::codec::meta_ref::decode_ref(&m.stored()).is_none());
        // a required field missing (17 entries, no updated_by: fine; drop ip instead)
        let mut m = Mp(vec![]);
        m.map(1).s("ip").s("x");
        assert!(crate::codec::meta_ref::decode_ref(&m.stored()).is_none());
        assert!(crate::codec::body::decode(&m.stored()).is_none());
        // the struct as an array, and an extension type in an unknown field
        let mut m = Mp(vec![]);
        m.arr(1).s("u1");
        assert!(crate::codec::meta_ref::decode_ref(&m.stored()).is_none());
        let mut m = Mp(vec![]);
        m.map(19).s("user_id").s("u1");
        odd_meta(&mut m, |m| {
            m.s("ext").raw(&[0xd4, 0x01, 0x02]);
        });
        assert!(crate::codec::meta_ref::decode_ref(&m.stored()).is_none());
        // a negative number where a count belongs, and a bin agent name (AgentTag takes a text only)
        let ok = crate::codec::body::encode(&crate::codec::body::Meta::default(), b"null");
        assert!(crate::codec::meta_ref::decode_ref(&ok).is_some());
        let mut m = Mp(vec![]);
        m.map(19).s("user_id").s("u1");
        odd_meta(&mut m, |m| {
            m.s("x").raw(&[0x00]);
        });
        let mut bad = m.0.clone();
        let rc = b"\xd9\x10referenced_count\x00";
        let pos = bad.windows(rc.len()).position(|w| w == rc).expect("referenced_count is there");
        bad[pos + rc.len() - 1] = 0xff; // -1
        let mut stored = (bad.len() as u32).to_be_bytes().to_vec();
        stored.extend_from_slice(&bad);
        assert!(crate::codec::body::decode(&stored).is_none());
        assert!(crate::codec::meta_ref::decode_ref(&stored).is_none());
    }

    #[test]
    fn anonymous_answer_leaves_out_ip_and_key_id_only() {
        for m in metas() {
            let (mut a, mut b) = (Vec::new(), Vec::new());
            write_record_json(&mut a, "id1", &m, b"{\"x\":1}");
            write_record(&mut b, "id1", &m, b"{\"x\":1}", true);
            let mut want: Value = serde_json::from_slice(&a).unwrap();
            want["ip"] = Value::Null;
            if let Some(name) = want["agent"].get("name").cloned() {
                want["agent"] = name;
            }
            let got: Value = serde_json::from_slice(&b).unwrap();
            assert_eq!(got, want);
        }
    }

    #[test]
    fn joined_page_equals_page_bytes() {
        let recs: Vec<Vec<u8>> = vec![b"{\"a\":1}".to_vec(), b"{\"b\":2}".to_vec(), b"{}".to_vec()];
        for (cursor, end) in [(None, true), (Some(vec![1u8, 2, 250]), false), (Some(vec![7u8]), true)] {
            for k in 0..=recs.len() {
                let joined = recs[..k].join(&b","[..]);
                assert_eq!(page_bytes_joined(&joined, cursor.clone(), end), page_bytes(recs[..k].to_vec(), cursor.clone(), end));
            }
        }
    }
}
