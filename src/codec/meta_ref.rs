//! A stored record's meta read in place: the same MessagePack map as `body::Meta` (written by `rmp_serde::to_vec_named`),
//! with every text borrowed from the stored bytes instead of copied into a new string, and the field names compared as
//! bytes. Used where a record is only written into an answer (public queries, which check no access):
//! `json::write_record_json` writes either form, the same bytes.
//!
//! The reader takes only what `Meta`'s own decoder takes, with the same required fields and defaults. Anything else
//! (a missing or repeated field, another type, a struct stored as an array, an extension type) makes it give up with
//! `None`, and the caller then reads the record with `body::decode` (see query::run). So a record is always shown, or
//! skipped, exactly as `body::decode` decides.

use super::keys::Val;

/// An index value, borrowed: what `Val` holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ValRef<'a> {
    Bool(bool),
    Num(f64),
    Str(&'a str),
}

impl<'a> ValRef<'a> {
    pub fn of(v: &'a Val) -> ValRef<'a> {
        match v {
            Val::Bool(b) => ValRef::Bool(*b),
            Val::Num(n) => ValRef::Num(*n),
            Val::Str(s) => ValRef::Str(s),
        }
    }
}

/// The agent key that last wrote the record, borrowed: what `AgentTag` holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AgentRef<'a> {
    Key { key_id: &'a str, name: &'a str },
    Name(&'a str),
}

#[derive(Debug, Default)]
pub struct SubCfgRef {
    pub is_subscription_record: bool,
    pub upload_to_feed: bool,
    pub notify_subscribers: bool,
    pub feed_referencing_records: bool,
    pub notify_referencing_records: bool,
}

#[derive(Debug)]
pub struct RestrictionRef<'a> {
    pub name: &'a str,
    pub value: Option<ValRef<'a>>,
    pub range: Option<ValRef<'a>>,
    pub condition: Option<&'a str>,
}

#[derive(Debug, Default)]
pub struct SourceRef<'a> {
    pub referencing_limit: Option<u64>,
    pub prevent_multiple_referencing: bool,
    pub can_remove_referencing_records: bool,
    pub can_modify_referencing_records: bool,
    pub only_granted_can_reference: bool,
    pub allow_granted_to_grant_others: bool,
    pub referencing_index_restrictions: Vec<RestrictionRef<'a>>,
}

/// `body::Meta` with the texts borrowed (its `referenced_count_indexed` and `notification` are checked, not kept:
/// they are not written into answers).
#[derive(Debug)]
pub struct MetaRef<'a> {
    pub user_id: &'a str,
    pub agent: Option<AgentRef<'a>>,
    pub collection: &'a str,
    pub level: &'a str,
    pub sub: SubCfgRef,
    pub index: Vec<(&'a str, ValRef<'a>)>,
    pub tags: Vec<&'a str>,
    pub reference: Option<&'a str>,
    pub unique_id: Option<&'a str>,
    pub source: SourceRef<'a>,
    pub readonly: bool,
    pub uploaded: u64,
    pub updated: u64,
    pub referenced_count: u64,
    pub ip: &'a str,
    pub updated_by: Option<&'a str>,
}

/// `body::decode`, with the meta read in place; `None` whenever `body::decode` is to decide.
pub fn decode_ref(bytes: &[u8]) -> Option<(MetaRef<'_>, &[u8])> {
    if bytes.len() < 4 {
        return None;
    }
    let n = u32::from_be_bytes(bytes[..4].try_into().ok()?) as usize;
    let mut r = Rd { b: bytes.get(4..4 + n)?, p: 0 };
    let meta = read_meta(&mut r)?;
    Some((meta, &bytes[4 + n..]))
}

/// A MessagePack reader over the stored bytes.
struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Rd<'a> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.p).copied()
    }
    fn byte(&mut self) -> Option<u8> {
        let v = self.peek()?;
        self.p += 1;
        Some(v)
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.p..self.p.checked_add(n)?)?;
        self.p += n;
        Some(s)
    }
    fn be(&mut self, n: usize) -> Option<u64> {
        Some(self.take(n)?.iter().fold(0u64, |a, &x| (a << 8) | x as u64))
    }
    /// A map's length (the struct form `to_vec_named` writes); anything else gives up.
    fn map_len(&mut self) -> Option<usize> {
        match self.byte()? {
            m @ 0x80..=0x8f => Some((m & 0x0f) as usize),
            0xde => Some(self.be(2)? as usize),
            0xdf => Some(self.be(4)? as usize),
            _ => None,
        }
    }
    fn arr_len(&mut self) -> Option<usize> {
        match self.byte()? {
            m @ 0x90..=0x9f => Some((m & 0x0f) as usize),
            0xdc => Some(self.be(2)? as usize),
            0xdd => Some(self.be(4)? as usize),
            _ => None,
        }
    }
    /// The bytes of a str, or of a bin when `bin` (a String takes both, as UTF-8).
    fn text_bytes(&mut self, bin: bool) -> Option<&'a [u8]> {
        let n = match self.byte()? {
            m @ 0xa0..=0xbf => (m & 0x1f) as usize,
            0xd9 => self.be(1)? as usize,
            0xda => self.be(2)? as usize,
            0xdb => self.be(4)? as usize,
            0xc4 if bin => self.be(1)? as usize,
            0xc5 if bin => self.be(2)? as usize,
            0xc6 if bin => self.be(4)? as usize,
            _ => return None,
        };
        self.take(n)
    }
    fn text(&mut self) -> Option<&'a str> {
        std::str::from_utf8(self.text_bytes(true)?).ok()
    }
    /// A struct's field name, a str or bin compared as bytes, as serde's generated field decoder takes it (no UTF-8
    /// check: an unknown name is skipped whatever its bytes).
    fn key(&mut self) -> Option<&'a [u8]> {
        self.text_bytes(true)
    }
    fn nil(&mut self) -> bool {
        if self.peek() == Some(0xc0) {
            self.p += 1;
            true
        } else {
            false
        }
    }
    fn boolean(&mut self) -> Option<bool> {
        match self.byte()? {
            0xc2 => Some(false),
            0xc3 => Some(true),
            _ => None,
        }
    }
    /// Any integer, as i128 (to tell negatives from u64 values).
    fn int(&mut self) -> Option<i128> {
        Some(match self.byte()? {
            v @ 0x00..=0x7f => v as i128,
            v @ 0xe0..=0xff => (v as i8) as i128,
            0xcc => self.be(1)? as i128,
            0xcd => self.be(2)? as i128,
            0xce => self.be(4)? as i128,
            0xcf => self.be(8)? as i128,
            0xd0 => (self.be(1)? as u8 as i8) as i128,
            0xd1 => (self.be(2)? as u16 as i16) as i128,
            0xd2 => (self.be(4)? as u32 as i32) as i128,
            0xd3 => (self.be(8)? as i64) as i128,
            _ => return None,
        })
    }
    fn u64(&mut self) -> Option<u64> {
        u64::try_from(self.int()?).ok()
    }
    /// An index value, as `Val`'s decoder takes it: a boolean, any number as f64, a text.
    fn val(&mut self) -> Option<ValRef<'a>> {
        match self.peek()? {
            0xc2 | 0xc3 => self.boolean().map(ValRef::Bool),
            0xca => Some(ValRef::Num(f32::from_bits(self.take(5)?[1..].iter().fold(0u32, |a, &x| (a << 8) | x as u32)) as f64)),
            0xcb => Some(ValRef::Num(f64::from_bits(self.take(9)?[1..].iter().fold(0u64, |a, &x| (a << 8) | x as u64)))),
            0xa0..=0xbf | 0xd9 | 0xda | 0xdb | 0xc4 | 0xc5 | 0xc6 => self.text().map(ValRef::Str),
            _ => {
                let i = self.int()?;
                // what serde hands the decoder: an i64 or a u64, then `as f64`
                Some(ValRef::Num(if i < 0 { i as i64 as f64 } else { i as u64 as f64 }))
            }
        }
    }
    /// Skips one value of any kind but an extension type (unknown fields, as serde's `IgnoredAny` does).
    fn skip(&mut self) -> Option<()> {
        match self.peek()? {
            0xc0 | 0xc2 | 0xc3 => {
                self.p += 1;
            }
            0xca => {
                self.take(5)?;
            }
            0xcb => {
                self.take(9)?;
            }
            0xa0..=0xbf | 0xd9 | 0xda | 0xdb | 0xc4 | 0xc5 | 0xc6 => {
                self.text_bytes(true)?;
            }
            0x80..=0x8f | 0xde | 0xdf => {
                for _ in 0..self.map_len()? {
                    self.skip()?;
                    self.skip()?;
                }
            }
            0x90..=0x9f | 0xdc | 0xdd => {
                for _ in 0..self.arr_len()? {
                    self.skip()?;
                }
            }
            _ => {
                self.int()?;
            }
        }
        Some(())
    }
    fn opt_text(&mut self) -> Option<Option<&'a str>> {
        if self.nil() {
            return Some(None);
        }
        self.text().map(Some)
    }
}

/// Reads a struct's map: `field` is called with each name and returns `Some(true)` when it knew and read the field
/// (each one once: a repeated field gives up, as serde refuses it), `Some(false)` to skip an unknown one.
fn fields<'a>(r: &mut Rd<'a>, mut field: impl FnMut(&mut Rd<'a>, &[u8], &mut u32) -> Option<bool>) -> Option<u32> {
    let mut seen = 0u32;
    for _ in 0..r.map_len()? {
        let k = r.key()?;
        if !field(r, k, &mut seen)? {
            r.skip()?;
        }
    }
    Some(seen)
}

/// Marks field `bit` read; a second time gives up.
fn once(seen: &mut u32, bit: u32) -> Option<()> {
    if *seen & (1 << bit) != 0 {
        return None;
    }
    *seen |= 1 << bit;
    Some(())
}

fn read_agent<'a>(r: &mut Rd<'a>) -> Option<AgentRef<'a>> {
    match r.peek()? {
        // AgentTag's decoder takes a text (not bytes) as a name
        0xa0..=0xbf | 0xd9 | 0xda | 0xdb => Some(AgentRef::Name(std::str::from_utf8(r.text_bytes(false)?).ok()?)),
        0x80..=0x8f | 0xde | 0xdf => {
            let (mut key_id, mut name) = (None, None);
            for _ in 0..r.map_len()? {
                // AgentTag's decoder reads its keys as Strings: they must be UTF-8
                match std::str::from_utf8(r.key()?).ok()?.as_bytes() {
                    b"key_id" => key_id = Some(r.text()?),
                    b"name" => name = Some(r.text()?),
                    _ => r.skip()?,
                }
            }
            Some(AgentRef::Key { key_id: key_id?, name: name? })
        }
        0x90..=0x9f | 0xdc | 0xdd => {
            if r.arr_len()? != 2 {
                return None;
            }
            Some(AgentRef::Key { key_id: r.text()?, name: r.text()? })
        }
        _ => None,
    }
}

fn read_sub(r: &mut Rd) -> Option<SubCfgRef> {
    let mut s = SubCfgRef::default();
    fields(r, |r, k, seen| {
        let (bit, slot) = match k {
            b"is_subscription_record" => (0, &mut s.is_subscription_record),
            b"upload_to_feed" => (1, &mut s.upload_to_feed),
            b"notify_subscribers" => (2, &mut s.notify_subscribers),
            b"feed_referencing_records" => (3, &mut s.feed_referencing_records),
            b"notify_referencing_records" => (4, &mut s.notify_referencing_records),
            _ => return Some(false),
        };
        once(seen, bit)?;
        *slot = r.boolean()?;
        Some(true)
    })?;
    Some(s)
}

fn read_restriction<'a>(r: &mut Rd<'a>) -> Option<RestrictionRef<'a>> {
    let (mut name, mut value, mut range, mut condition) = (None, None, None, None);
    fields(r, |r, k, seen| {
        match k {
            b"name" => {
                once(seen, 0)?;
                name = Some(r.text()?);
            }
            b"value" => {
                once(seen, 1)?;
                value = if r.nil() { None } else { Some(r.val()?) };
            }
            b"range" => {
                once(seen, 2)?;
                range = if r.nil() { None } else { Some(r.val()?) };
            }
            b"condition" => {
                once(seen, 3)?;
                condition = r.opt_text()?;
            }
            _ => return Some(false),
        }
        Some(true)
    })?;
    Some(RestrictionRef { name: name?, value, range, condition })
}

fn read_source<'a>(r: &mut Rd<'a>) -> Option<SourceRef<'a>> {
    let mut s = SourceRef::default();
    fields(r, |r, k, seen| {
        let bit = match k {
            b"referencing_limit" => {
                once(seen, 0)?;
                s.referencing_limit = if r.nil() { None } else { Some(r.u64()?) };
                return Some(true);
            }
            b"referencing_index_restrictions" => {
                once(seen, 1)?;
                for _ in 0..r.arr_len()? {
                    s.referencing_index_restrictions.push(read_restriction(r)?);
                }
                return Some(true);
            }
            b"prevent_multiple_referencing" => 2,
            b"can_remove_referencing_records" => 3,
            b"can_modify_referencing_records" => 4,
            b"only_granted_can_reference" => 5,
            b"allow_granted_to_grant_others" => 6,
            _ => return Some(false),
        };
        once(seen, bit)?;
        let v = r.boolean()?;
        *match bit {
            2 => &mut s.prevent_multiple_referencing,
            3 => &mut s.can_remove_referencing_records,
            4 => &mut s.can_modify_referencing_records,
            5 => &mut s.only_granted_can_reference,
            _ => &mut s.allow_granted_to_grant_others,
        } = v;
        Some(true)
    })?;
    Some(s)
}

/// `Notification { title, body }`: checked (both texts required), not kept.
fn check_notification(r: &mut Rd) -> Option<()> {
    let seen = fields(r, |r, k, seen| {
        let bit = match k {
            b"title" => 0,
            b"body" => 1,
            _ => return Some(false),
        };
        once(seen, bit)?;
        r.text()?;
        Some(true)
    })?;
    (seen == 0b11).then_some(())
}

fn read_meta<'a>(r: &mut Rd<'a>) -> Option<MetaRef<'a>> {
    let (mut user_id, mut agent, mut collection, mut level, mut sub, mut index, mut tags) = (None, None, None, None, None, None, None);
    let (mut reference, mut unique_id, mut source, mut readonly, mut uploaded, mut updated) = (None, None, None, None, None, None);
    let (mut referenced_count, mut referenced_count_indexed, mut ip, mut updated_by) = (None, None, None, None);
    fields(r, |r, k, seen| {
        match k {
            b"user_id" => {
                once(seen, 0)?;
                user_id = Some(r.text()?);
            }
            b"agent" => {
                once(seen, 1)?;
                agent = if r.nil() { None } else { Some(read_agent(r)?) };
            }
            b"collection" => {
                once(seen, 2)?;
                collection = Some(r.text()?);
            }
            b"level" => {
                once(seen, 3)?;
                level = Some(r.text()?);
            }
            b"sub" => {
                once(seen, 4)?;
                sub = Some(read_sub(r)?);
            }
            b"index" => {
                once(seen, 5)?;
                let n = r.arr_len()?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    if r.arr_len()? != 2 {
                        return None;
                    }
                    v.push((r.text()?, r.val()?));
                }
                index = Some(v);
            }
            b"tags" => {
                once(seen, 6)?;
                let n = r.arr_len()?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(r.text()?);
                }
                tags = Some(v);
            }
            b"reference" => {
                once(seen, 7)?;
                reference = Some(r.opt_text()?);
            }
            b"unique_id" => {
                once(seen, 8)?;
                unique_id = Some(r.opt_text()?);
            }
            b"source" => {
                once(seen, 9)?;
                source = Some(read_source(r)?);
            }
            b"readonly" => {
                once(seen, 10)?;
                readonly = Some(r.boolean()?);
            }
            b"uploaded" => {
                once(seen, 11)?;
                uploaded = Some(r.u64()?);
            }
            b"updated" => {
                once(seen, 12)?;
                updated = Some(r.u64()?);
            }
            b"referenced_count" => {
                once(seen, 13)?;
                referenced_count = Some(r.u64()?);
            }
            b"referenced_count_indexed" => {
                once(seen, 14)?;
                referenced_count_indexed = Some(r.u64()?);
            }
            b"ip" => {
                once(seen, 15)?;
                ip = Some(r.text()?);
            }
            b"notification" => {
                once(seen, 16)?;
                if !r.nil() {
                    check_notification(r)?;
                }
            }
            b"updated_by" => {
                once(seen, 17)?;
                updated_by = Some(r.opt_text()?);
            }
            _ => return Some(false),
        }
        Some(true)
    })?;
    referenced_count_indexed?;
    Some(MetaRef {
        user_id: user_id?,
        agent,
        collection: collection?,
        level: level?,
        sub: sub?,
        index: index?,
        tags: tags?,
        reference: reference.flatten(),
        unique_id: unique_id.flatten(),
        source: source?,
        readonly: readonly?,
        uploaded: uploaded?,
        updated: updated?,
        referenced_count: referenced_count?,
        ip: ip?,
        updated_by: updated_by.flatten(),
    })
}
