//! JSON shapes and small parsing helpers.

use crate::codec::body::{Meta, Restriction};
use crate::codec::keys::Val;
use crate::error::{ApiError, ApiResult};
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

#[derive(Serialize)]
struct CollectionOut<'a> {
    access_level: &'a str,
    name: &'a str,
    subscription: SubscriptionOut,
}

#[derive(Serialize)]
struct SubscriptionOut {
    feed_referencing_records: bool,
    is_subscription_record: bool,
    notify_referencing_records: bool,
    notify_subscribers: bool,
    upload_to_feed: bool,
}

#[derive(Serialize)]
struct IndexOut<'a> {
    name: &'a str,
    value: ValOut<'a>,
}

/// An index value written as `Val::to_json` would give it (whole numbers below 2^53 as integers), without building
/// a JSON value first.
struct ValOut<'a>(&'a Val);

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

#[derive(Serialize)]
struct RestrictionOut<'a> {
    condition: &'a Option<String>,
    name: &'a str,
    range: Option<ValOut<'a>>,
    value: Option<ValOut<'a>>,
}

/// Appends the record's JSON text (the same text `record_json` serializes to) to `out`.
pub fn write_record_json(out: &mut Vec<u8>, id: &str, m: &Meta, data: &[u8]) {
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
    let f = body.get("fetch").cloned().unwrap_or(Value::Null);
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
