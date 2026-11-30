//! A stored record: `[u32 meta length][MessagePack meta][raw JSON data]`.

use super::keys::Val;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SubCfg {
    #[serde(default)]
    pub is_subscription_record: bool,
    #[serde(default)]
    pub upload_to_feed: bool,
    #[serde(default)]
    pub notify_subscribers: bool,
    #[serde(default)]
    pub feed_referencing_records: bool,
    #[serde(default)]
    pub notify_referencing_records: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Restriction {
    pub name: String,
    #[serde(default)]
    pub value: Option<Val>,
    #[serde(default)]
    pub range: Option<Val>,
    #[serde(default)]
    pub condition: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Source {
    #[serde(default)]
    pub referencing_limit: Option<u64>,
    #[serde(default)]
    pub prevent_multiple_referencing: bool,
    #[serde(default)]
    pub can_remove_referencing_records: bool,
    /// The uploader may change the data, tags and index of other users' records that reference this one, or
    /// unlink them. Set when the record is created; only the admin turns it on later.
    #[serde(default)]
    pub can_modify_referencing_records: bool,
    #[serde(default)]
    pub only_granted_can_reference: bool,
    #[serde(default)]
    pub allow_granted_to_grant_others: bool,
    #[serde(default)]
    pub referencing_index_restrictions: Vec<Restriction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    pub title: String,
    pub body: String,
}

/// The agent key that last wrote a record. Records written before the key id was kept hold the name alone.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum AgentTag {
    Key { key_id: String, name: String },
    Name(String),
}

// Read by the value's own type, as `#[serde(untagged)]` decided (a map or pair is a key, a string a name), without
// buffering the value and trying each variant in turn.
impl<'de> Deserialize<'de> for AgentTag {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = AgentTag;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an agent key {key_id, name} or a key name")
            }
            fn visit_str<E>(self, v: &str) -> Result<AgentTag, E> {
                Ok(AgentTag::Name(v.to_string()))
            }
            fn visit_string<E>(self, v: String) -> Result<AgentTag, E> {
                Ok(AgentTag::Name(v))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut m: A) -> Result<AgentTag, A::Error> {
                let (mut key_id, mut name) = (None, None);
                while let Some(k) = m.next_key::<String>()? {
                    match k.as_str() {
                        "key_id" => key_id = Some(m.next_value::<String>()?),
                        "name" => name = Some(m.next_value::<String>()?),
                        _ => {
                            m.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                }
                match (key_id, name) {
                    (Some(key_id), Some(name)) => Ok(AgentTag::Key { key_id, name }),
                    _ => Err(serde::de::Error::custom("data did not match any variant of untagged enum AgentTag")),
                }
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut s: A) -> Result<AgentTag, A::Error> {
                let key_id = s.next_element::<String>()?;
                let name = s.next_element::<String>()?;
                match (key_id, name) {
                    (Some(key_id), Some(name)) => Ok(AgentTag::Key { key_id, name }),
                    _ => Err(serde::de::Error::custom("data did not match any variant of untagged enum AgentTag")),
                }
            }
        }
        d.deserialize_any(V)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub user_id: String,
    pub agent: Option<AgentTag>,
    pub collection: String,
    /// "00".."99" or "**"
    pub level: String,
    pub sub: SubCfg,
    pub index: Vec<(String, Val)>,
    pub tags: Vec<String>,
    pub reference: Option<String>,
    pub unique_id: Option<String>,
    pub source: Source,
    pub readonly: bool,
    pub uploaded: u64,
    pub updated: u64,
    /// Exact count, updated with the referencing record.
    pub referenced_count: u64,
    /// The count the `f` sort keys were last written with (moved by the worker).
    pub referenced_count_indexed: u64,
    pub ip: String,
    pub notification: Option<Notification>,
    /// Who last changed the record when that was not its uploader: the referenced record's uploader (their user
    /// id, under can_modify_referencing_records) or "admin". Cleared when the uploader saves the record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by: Option<String>,
}

impl Meta {
    /// The owner view uses the subscription owner component only for subscription records.
    pub fn sub_owner(&self) -> &str {
        if self.sub.is_subscription_record {
            &self.user_id
        } else {
            ""
        }
    }
    pub fn is_private(&self) -> bool {
        self.level == "**"
    }
    pub fn level_num(&self) -> Option<u8> {
        self.level.parse().ok()
    }
}

pub fn encode(meta: &Meta, data_json: &[u8]) -> Vec<u8> {
    let m = rmp_serde::to_vec_named(meta).expect("meta encodes");
    let mut out = Vec::with_capacity(4 + m.len() + data_json.len());
    out.extend_from_slice(&(m.len() as u32).to_be_bytes());
    out.extend_from_slice(&m);
    out.extend_from_slice(data_json);
    out
}

pub fn decode(bytes: &[u8]) -> Option<(Meta, &[u8])> {
    if bytes.len() < 4 {
        return None;
    }
    let n = u32::from_be_bytes(bytes[..4].try_into().ok()?) as usize;
    let meta: Meta = rmp_serde::from_slice(bytes.get(4..4 + n)?).ok()?;
    Some((meta, &bytes[4 + n..]))
}
