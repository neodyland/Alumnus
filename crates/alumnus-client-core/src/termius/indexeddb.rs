use std::collections::{BTreeMap, HashMap};

use super::Error;

const DATABASE_NAME: u8 = 201;
const OBJECT_STORE_META: u8 = 50;
const OBJECT_STORE_DATA: u64 = 1;
const MAX_DEPTH: usize = 32;
const MAX_SPARSE_LENGTH: u64 = 1 << 16;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Value {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Date(f64),
    Array(Vec<Value>),
    SparseArray(u64, Vec<(String, Value)>),
    Object(Vec<(String, Value)>),
}

impl Value {
    pub(super) fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Self::Object(fields) => fields
                .iter()
                .find_map(|(name, value)| (name == key).then_some(value)),
            _ => None,
        }
    }

    pub(super) fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(value) => Some(*value),
            _ => None,
        }
    }
}

/// The rows of one object store. Rows that could not be decoded are only counted.
#[derive(Default)]
pub(super) struct Store {
    pub(super) rows: Vec<Value>,
    pub(super) unreadable: usize,
}

/// Iterate in key order because the first matching import wins in Replace mode.
pub(super) fn stores(
    entries: &BTreeMap<Vec<u8>, Vec<u8>>,
    names: &[&str],
    budget: &mut usize,
) -> Result<HashMap<String, Store>, Error> {
    let databases: HashMap<u64, &str> = entries
        .iter()
        .filter_map(|(key, value)| {
            let name = database_name(key)?;
            let id = value
                .iter()
                .take(8)
                .enumerate()
                .fold(0u64, |id, (index, byte)| {
                    id | u64::from(*byte) << (index * 8)
                });
            names
                .iter()
                .find(|candidate| **candidate == name)
                .map(|name| (id, *name))
        })
        .collect();
    let mut store_ids: HashMap<u64, u64> = HashMap::new();
    for (key, value) in entries {
        let Some((database, 0, 0, at)) = prefix(key) else {
            continue;
        };
        let Some(&name) = databases.get(&database) else {
            continue;
        };
        if key.get(at) != Some(&OBJECT_STORE_META) {
            continue;
        }
        let mut at = at + 1;
        let Some(store) = varint(key, &mut at) else {
            continue;
        };
        if key.get(at..) == Some(&[0][..]) && utf16_be(value).as_deref() == Some(name) {
            store_ids.insert(database, store);
        }
    }
    let mut result: HashMap<String, Store> = databases
        .values()
        .map(|name| ((*name).to_owned(), Store::default()))
        .collect();
    for (key, value) in entries {
        let Some((database, store, OBJECT_STORE_DATA, _)) = prefix(key) else {
            continue;
        };
        if store_ids.get(&database) != Some(&store) {
            continue;
        }
        let target = result
            .get_mut(databases[&database])
            .expect("every database has a store");
        match record(value, budget)? {
            Some(value) => target.rows.push(value),
            None => target.unreadable += 1,
        }
    }
    Ok(result)
}

/// Chromium's KeyPrefix: one byte of field widths, then little-endian database, object store,
/// and index ids. Returns the ids and the length of the prefix.
fn prefix(key: &[u8]) -> Option<(u64, u64, u64, usize)> {
    let widths = *key.first()?;
    let sizes = [
        usize::from(widths >> 5 & 0x07) + 1,
        usize::from(widths >> 2 & 0x07) + 1,
        usize::from(widths & 0x03) + 1,
    ];
    let mut at = 1;
    let mut ids = [0u64; 3];
    for (id, size) in ids.iter_mut().zip(sizes) {
        let bytes = key.get(at..at + size)?;
        *id = bytes
            .iter()
            .rev()
            .fold(0u64, |id, byte| id << 8 | u64::from(*byte));
        at += size;
    }
    Some((ids[0], ids[1], ids[2], at))
}

fn database_name(key: &[u8]) -> Option<String> {
    let rest = key.strip_prefix(&[0, 0, 0, 0, DATABASE_NAME])?;
    let mut at = 0;
    string_with_length(rest, &mut at)?;
    let name = string_with_length(rest, &mut at)?;
    (at == rest.len()).then_some(name)
}

fn string_with_length(bytes: &[u8], at: &mut usize) -> Option<String> {
    let length = usize::try_from(varint(bytes, at)?).ok()?.checked_mul(2)?;
    let raw = bytes.get(*at..at.checked_add(length)?)?;
    *at += length;
    utf16_be(raw)
}

fn utf16_be(bytes: &[u8]) -> Option<String> {
    utf16(bytes, u16::from_be_bytes)
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> Option<String> {
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    String::from_utf16(&pairs.iter().map(|pair| unit(*pair)).collect::<Vec<_>>()).ok()
}

fn varint(bytes: &[u8], at: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *bytes.get(*at)?;
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// An object store value: Chromium's record version, then Blink's envelope around V8's
/// serialization.
fn record(value: &[u8], budget: &mut usize) -> Result<Option<Value>, Error> {
    let mut at = 0;
    if varint(value, &mut at).is_none() {
        return Ok(None);
    }
    let bytes = &value[at..];
    let Some(raw) = bytes.strip_prefix(&[0xff, 0x11, 0x02]) else {
        return Ok(envelope(bytes));
    };
    match super::decompress(raw, budget) {
        Ok(inflated) => Ok(envelope(&inflated)),
        Err(Error::Format) => Ok(None),
        Err(error) => Err(error),
    }
}

fn envelope(bytes: &[u8]) -> Option<Value> {
    const REQUIRES_PROCESSING: u64 = 0x11;
    const FIRST_VERSION_WITH_TRAILER: u64 = 21;
    const TRAILER_TAG: u8 = 0xfe;
    const TRAILER_SIZE: usize = 13;
    if bytes.first() != Some(&0xff) {
        return None;
    }
    let mut at = 1;
    let version = varint(bytes, &mut at)?;
    if version == REQUIRES_PROCESSING {
        return None;
    }
    if version >= FIRST_VERSION_WITH_TRAILER {
        if bytes.get(at) != Some(&TRAILER_TAG) {
            return None;
        }
        at += TRAILER_SIZE;
    }
    let mut reader = V8 { bytes, at };
    if reader.tag()? != 0xff {
        return None;
    }
    reader.varint()?;
    reader.value(0)
}

/// The subset of V8's ValueDeserializer that IndexedDB records of plain JSON-like objects use.
struct V8<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl V8<'_> {
    fn byte(&mut self) -> Option<u8> {
        let byte = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(byte)
    }

    fn varint(&mut self) -> Option<u64> {
        varint(self.bytes, &mut self.at)
    }

    fn raw(&mut self, length: u64) -> Option<&[u8]> {
        let end = self.at.checked_add(usize::try_from(length).ok()?)?;
        let raw = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(raw)
    }

    fn tag(&mut self) -> Option<u8> {
        const PADDING: u8 = 0;
        const VERIFY_OBJECT_COUNT: u8 = b'?';
        loop {
            match self.byte()? {
                PADDING => {}
                VERIFY_OBJECT_COUNT => {
                    self.varint()?;
                }
                tag => return Some(tag),
            }
        }
    }

    fn at_end_tag(&mut self, end: u8) -> Option<bool> {
        let start = self.at;
        let found = self.tag()? == end;
        if !found {
            self.at = start;
        }
        Some(found)
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        Some(match self.tag()? {
            b'_' | b'-' => Value::Undefined,
            b'0' => Value::Null,
            b'T' => Value::Bool(true),
            b'F' => Value::Bool(false),
            b'I' => {
                let raw = self.varint()?;
                Value::Number(((raw >> 1) as i64 ^ -((raw & 1) as i64)) as f64)
            }
            b'U' => Value::Number(self.varint()? as f64),
            b'N' => Value::Number(self.double()?),
            b'D' => Value::Date(self.double()?),
            b'"' => {
                let length = self.varint()?;
                Value::String(
                    self.raw(length)?
                        .iter()
                        .map(|&byte| char::from(byte))
                        .collect(),
                )
            }
            b'c' => {
                let length = self.varint()?;
                Value::String(utf16(self.raw(length)?, u16::from_le_bytes)?)
            }
            b'S' => {
                let length = self.varint()?;
                Value::String(String::from_utf8(self.raw(length)?.to_vec()).ok()?)
            }
            b'o' => {
                let fields = self.properties(b'{', depth)?;
                (self.varint()? == fields.len() as u64).then_some(())?;
                Value::Object(fields)
            }
            b'A' => {
                let length = self.varint()?;
                let mut items = Vec::new();
                for _ in 0..length {
                    items.push(self.value(depth + 1)?);
                }
                for (key, value) in self.array_properties(b'$', length, depth)? {
                    if let Some(slot) = key
                        .parse::<usize>()
                        .ok()
                        .and_then(|index| items.get_mut(index))
                    {
                        *slot = value;
                    }
                }
                Value::Array(items)
            }
            b'a' => {
                let length = self.varint()?;
                if length > MAX_SPARSE_LENGTH {
                    return None;
                }
                // Holes have no serialized cost, so never allocate a slot for each one.
                Value::SparseArray(length, self.array_properties(b'@', length, depth)?)
            }
            _ => return None,
        })
    }

    fn double(&mut self) -> Option<f64> {
        Some(f64::from_le_bytes(self.raw(8)?.try_into().ok()?))
    }

    fn properties(&mut self, end: u8, depth: usize) -> Option<Vec<(String, Value)>> {
        let mut fields = Vec::new();
        while !self.at_end_tag(end)? {
            let key = match self.value(depth + 1)? {
                Value::String(key) => key,
                Value::Number(index) => index.to_string(),
                _ => return None,
            };
            fields.push((key, self.value(depth + 1)?));
        }
        Some(fields)
    }

    fn array_properties(
        &mut self,
        end: u8,
        length: u64,
        depth: usize,
    ) -> Option<Vec<(String, Value)>> {
        let properties = self.properties(end, depth)?;
        (self.varint()? == properties.len() as u64).then_some(())?;
        (self.varint()? == length).then_some(properties)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_byte(text: &str) -> Vec<u8> {
        let mut out = vec![b'"', text.len() as u8];
        out.extend_from_slice(text.as_bytes());
        out
    }

    fn wrap(v8: &[u8], blink_version: u8) -> Vec<u8> {
        let mut out = vec![0x01, 0xff, blink_version];
        if blink_version >= 21 {
            out.push(0xfe);
            out.extend_from_slice(&[0; 12]);
        }
        out.extend_from_slice(&[0xff, 0x0f]);
        out.extend_from_slice(v8);
        out
    }

    fn sample() -> Vec<u8> {
        let mut v8 = vec![b'o'];
        v8.extend(one_byte("port"));
        v8.extend_from_slice(&[b'I', 0x80, 0x01]);
        v8.extend(one_byte("delta"));
        v8.extend_from_slice(&[b'I', 0x03]);
        v8.extend(one_byte("label"));
        v8.extend_from_slice(&[0x00, b'c', 0x04, 0xe9, 0x00, 0x41, 0x00]);
        v8.extend(one_byte("ref"));
        v8.push(b'o');
        v8.extend(one_byte("local_id"));
        v8.push(b'N');
        v8.extend_from_slice(&7.5f64.to_le_bytes());
        v8.extend_from_slice(&[b'{', 0x01]);
        v8.extend(one_byte("tags"));
        v8.extend_from_slice(&[b'A', 0x02, b'0', b'T', b'$', 0x00, 0x02]);
        v8.extend(one_byte("gap"));
        v8.extend_from_slice(&[b'a', 0x03, b'I', 0x04, b'F', b'@', 0x01, 0x03]);
        v8.extend(one_byte("seen"));
        v8.push(b'D');
        v8.extend_from_slice(&1.0f64.to_le_bytes());
        v8.extend(one_byte("note"));
        v8.extend_from_slice(&[b'_', b'{', 0x08]);
        v8
    }

    fn expected() -> Value {
        Value::Object(vec![
            ("port".into(), Value::Number(64.0)),
            ("delta".into(), Value::Number(-2.0)),
            ("label".into(), Value::String("\u{e9}A".into())),
            (
                "ref".into(),
                Value::Object(vec![("local_id".into(), Value::Number(7.5))]),
            ),
            (
                "tags".into(),
                Value::Array(vec![Value::Null, Value::Bool(true)]),
            ),
            (
                "gap".into(),
                Value::SparseArray(3, vec![("2".into(), Value::Bool(false))]),
            ),
            ("seen".into(), Value::Date(1.0)),
            ("note".into(), Value::Undefined),
        ])
    }

    #[test]
    fn large_sparse_arrays_store_only_present_elements() {
        let sparse = [b'a', 0x80, 0x80, 4, b'@', 0, 0x80, 0x80, 4];
        let mut data = vec![b'A', 2];
        data.extend(sparse);
        data.extend(sparse);
        data.extend([b'$', 0, 2]);
        assert_eq!(
            record(&wrap(&data, 21), &mut 0).unwrap(),
            Some(Value::Array(vec![Value::SparseArray(65536, vec![]); 2]))
        );
    }

    #[test]
    fn v8_objects_decode_with_and_without_trailer() {
        for version in [20, 21] {
            assert_eq!(
                record(&wrap(&sample(), version), &mut 0).unwrap(),
                Some(expected())
            );
        }
    }

    #[test]
    fn snappy_wrapped_values_decode() {
        let inner = wrap(&sample(), 21);
        let mut value = vec![0x01, 0xff, 0x11, 0x02];
        value.extend(snap::raw::Encoder::new().compress_vec(&inner[1..]).unwrap());
        let mut remaining = 2 * (inner.len() - 1) - 1;
        assert_eq!(record(&value, &mut remaining).unwrap(), Some(expected()));
        assert_eq!(remaining, inner.len() - 2);
        assert!(matches!(
            record(&value, &mut remaining),
            Err(Error::TooLarge)
        ));
    }

    #[test]
    fn oversized_snappy_header_fails_before_decoding_the_body() {
        let truncated = [1, 0xff, 0x11, 2, 0x81, 0x80, 0x80, 0x80, 1];
        let mut budget = super::super::MAX_TOTAL_BYTES;
        assert!(matches!(
            record(&truncated, &mut budget),
            Err(Error::TooLarge)
        ));
    }

    #[test]
    fn unknown_tags_and_count_mismatches_are_rejected() {
        assert_eq!(record(&wrap(&[b'R', 0x00], 21), &mut 0).unwrap(), None);
        assert_eq!(
            record(&wrap(&[b'o', b'{', 0x01], 21), &mut 0).unwrap(),
            None
        );
    }

    fn utf16(text: &str) -> Vec<u8> {
        let mut out = vec![text.len() as u8];
        out.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        out
    }

    #[test]
    fn stores_resolve_database_and_store_names() {
        let mut entries = BTreeMap::new();
        let mut name_key = vec![0, 0, 0, 0, DATABASE_NAME];
        name_key.extend(utf16("file__0"));
        name_key.extend(utf16("hosts"));
        entries.insert(name_key, vec![3]);
        let mut other_key = vec![0, 0, 0, 0, DATABASE_NAME];
        other_key.extend(utf16("file__0"));
        other_key.extend(utf16("history"));
        entries.insert(other_key, vec![4]);
        entries.insert(
            vec![0, 3, 0, 0, OBJECT_STORE_META, 1, 0],
            "hosts".encode_utf16().flat_map(u16::to_be_bytes).collect(),
        );
        entries.insert(
            vec![0, 4, 0, 0, OBJECT_STORE_META, 1, 0],
            "history"
                .encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect(),
        );
        entries.insert(vec![0, 3, 1, 1, 3, 3], wrap(&one_byte("second"), 21));
        entries.insert(vec![0, 3, 1, 1, 3, 1], wrap(&sample(), 21));
        entries.insert(vec![0, 3, 1, 1, 3, 2], vec![0x01, 0x00]);
        entries.insert(vec![0, 3, 1, 2, 3, 1], wrap(&sample(), 21));
        entries.insert(vec![0, 4, 1, 1, 3, 1], wrap(&sample(), 21));
        let stores = stores(&entries, &["hosts", "keys"], &mut 0).unwrap();
        assert_eq!(stores.len(), 1);
        assert_eq!(
            stores["hosts"].rows,
            vec![expected(), Value::String("second".into())]
        );
        assert_eq!(stores["hosts"].unreadable, 1);
    }
}
