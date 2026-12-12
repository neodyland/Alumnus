use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use super::Error;

const MAX_TOTAL_BYTES: usize = 256 * 1024 * 1024;
const LOG_BLOCK: usize = 32 * 1024;
const LOG_HEADER: usize = 7;
const TABLE_MAGIC: u64 = 0xdb47_7524_8b80_fb57;
const FOOTER: usize = 48;
const BLOCK_TRAILER: usize = 5;

/// Live user keys and values of a LevelDB directory: the newest sequence number of each key
/// wins, and keys whose newest entry is a deletion are dropped.
pub(super) fn read(dir: &Path) -> Result<HashMap<Vec<u8>, Vec<u8>>, Error> {
    let mut budget = MAX_TOTAL_BYTES;
    let current = current_manifest(dir)?;
    let manifest = dir.join(&current);
    let bytes = read_file(&manifest, budget)?;
    let manifest_size = bytes.len();
    budget -= manifest_size;
    let mut live = LiveFiles::default();
    if !records(&bytes, |edit| live.apply(edit))? {
        return Err(Error::Format);
    }
    let min_log = live.min_log.ok_or(Error::Format)?;
    let mut newest = Newest::default();
    for number in live.tables {
        let mut path = dir.join(format!("{number:06}.ldb"));
        if !path.try_exists()? {
            path.set_extension("sst");
        }
        let bytes = read_file(&path, budget)?;
        budget -= bytes.len();
        table(&bytes, &mut budget, &mut newest)?;
    }
    // A rotated WAL may already contain writes before its number reaches the manifest.
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(number) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".log"))
            .and_then(|number| number.parse::<u64>().ok())
        else {
            continue;
        };
        if number == 0 || (number < min_log && number != live.prev_log) {
            continue;
        }
        let bytes = read_file(&path, budget)?;
        budget -= bytes.len();
        records(&bytes, |record| batch(record, &mut newest))?;
    }
    // Do not combine tables and logs from different compactions.
    if current_manifest(dir)? != current || manifest.metadata()?.len() != manifest_size as u64 {
        return Err(Error::Format);
    }
    Ok(newest
        .0
        .into_iter()
        .filter_map(|(key, (_, value))| Some((key, value?)))
        .collect())
}

fn read_file(path: &Path, budget: usize) -> Result<zeroize::Zeroizing<Vec<u8>>, Error> {
    crate::file_import::read(path, budget).map_err(|error| match error {
        crate::file_import::Error::Io(error) => Error::Read(error),
        crate::file_import::Error::NotFile => Error::Format,
        crate::file_import::Error::TooLarge => Error::TooLarge,
    })
}

fn current_manifest(dir: &Path) -> Result<String, Error> {
    let bytes = read_file(&dir.join("CURRENT"), 128)?;
    let name = std::str::from_utf8(&bytes)
        .map_err(|_| Error::Format)?
        .trim_end();
    if !name.strip_prefix("MANIFEST-").is_some_and(|number| {
        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    }) {
        return Err(Error::Format);
    }
    Ok(name.to_owned())
}

#[derive(Default)]
struct LiveFiles {
    min_log: Option<u64>,
    prev_log: u64,
    tables: HashSet<u64>,
}

impl LiveFiles {
    /// LevelDB VersionEdit tags. A level change deletes and re-adds the same file number.
    fn apply(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let mut at = 0;
        let skip_string = |at: &mut usize| {
            let length = varint(bytes, at)?;
            slice(bytes, at, length).map(|_| ())
        };
        while at < bytes.len() {
            match varint(bytes, &mut at)? {
                1 => skip_string(&mut at)?,
                2 => self.min_log = Some(varint(bytes, &mut at)?),
                3 | 4 => {
                    varint(bytes, &mut at)?;
                }
                5 => {
                    varint(bytes, &mut at)?;
                    skip_string(&mut at)?;
                }
                6 => {
                    varint(bytes, &mut at)?;
                    self.tables.remove(&varint(bytes, &mut at)?);
                }
                7 => {
                    varint(bytes, &mut at)?;
                    self.tables.insert(varint(bytes, &mut at)?);
                    varint(bytes, &mut at)?;
                    skip_string(&mut at)?;
                    skip_string(&mut at)?;
                }
                9 => self.prev_log = varint(bytes, &mut at)?,
                _ => return Err(Error::Format),
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Newest(HashMap<Vec<u8>, (u64, Option<Vec<u8>>)>);

impl Newest {
    fn put(&mut self, key: &[u8], sequence: u64, value: Option<&[u8]>) {
        match self.0.get_mut(key) {
            Some((current, _)) if *current > sequence => {}
            Some(entry) => *entry = (sequence, value.map(<[u8]>::to_vec)),
            None => {
                self.0
                    .insert(key.to_vec(), (sequence, value.map(<[u8]>::to_vec)));
            }
        }
    }
}

fn varint(bytes: &[u8], at: &mut usize) -> Result<u64, Error> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *bytes.get(*at).ok_or(Error::Format)?;
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(Error::Format)
}

fn slice<'a>(bytes: &'a [u8], at: &mut usize, length: u64) -> Result<&'a [u8], Error> {
    let end = at
        .checked_add(usize::try_from(length).map_err(|_| Error::Format)?)
        .filter(|&end| end <= bytes.len())
        .ok_or(Error::Format)?;
    let result = &bytes[*at..end];
    *at = end;
    Ok(result)
}

/// The manifest and write-ahead logs use the same fragmented record format.
/// Returns false for an unfinished final record, which is safe to ignore only in a WAL.
fn records(bytes: &[u8], mut visit: impl FnMut(&[u8]) -> Result<(), Error>) -> Result<bool, Error> {
    let mut record = Vec::new();
    let mut in_record = false;
    for block in bytes.chunks(LOG_BLOCK) {
        let mut at = 0;
        while block.len() - at >= LOG_HEADER {
            let length = usize::from(u16::from_le_bytes([block[at + 4], block[at + 5]]));
            let kind = block[at + 6];
            let start = at + LOG_HEADER;
            if kind == 0 && block[at..].iter().all(|byte| *byte == 0) {
                break;
            }
            let Some(data) = block.get(start..start + length) else {
                return if block.len() < LOG_BLOCK {
                    Ok(false)
                } else {
                    Err(Error::Format)
                };
            };
            at = start + length;
            match kind {
                1 if !in_record => visit(data)?,
                2 if !in_record => {
                    record.clear();
                    record.extend_from_slice(data);
                    in_record = true;
                }
                3 | 4 if in_record => {
                    record.extend_from_slice(data);
                    if kind == 4 {
                        visit(&record)?;
                        in_record = false;
                    }
                }
                _ => return Err(Error::Format),
            }
        }
    }
    Ok(!in_record)
}

fn batch(bytes: &[u8], newest: &mut Newest) -> Result<(), Error> {
    if bytes.len() < 12 {
        return Err(Error::Format);
    }
    let sequence = u64::from_le_bytes(bytes[..8].try_into().expect("eight bytes"));
    let count = u32::from_le_bytes(bytes[8..12].try_into().expect("four bytes"));
    let mut at = 12;
    for offset in 0..u64::from(count) {
        let kind = *bytes.get(at).ok_or(Error::Format)?;
        at += 1;
        let length = varint(bytes, &mut at)?;
        let key = slice(bytes, &mut at, length)?;
        let value = match kind {
            0 => None,
            1 => {
                let length = varint(bytes, &mut at)?;
                Some(slice(bytes, &mut at, length)?)
            }
            _ => return Err(Error::Format),
        };
        newest.put(key, sequence + offset, value);
    }
    Ok(())
}

fn table(bytes: &[u8], budget: &mut usize, newest: &mut Newest) -> Result<(), Error> {
    if bytes.len() < FOOTER {
        return Err(Error::Format);
    }
    let footer = &bytes[bytes.len() - FOOTER..];
    if u64::from_le_bytes(footer[40..].try_into().expect("eight bytes")) != TABLE_MAGIC {
        return Err(Error::Format);
    }
    let mut at = 0;
    varint(footer, &mut at)?;
    varint(footer, &mut at)?;
    let index = block(
        bytes,
        varint(footer, &mut at)?,
        varint(footer, &mut at)?,
        budget,
    )?;
    for (_, handle) in entries(&index)? {
        let mut at = 0;
        let data = block(
            bytes,
            varint(&handle, &mut at)?,
            varint(&handle, &mut at)?,
            budget,
        )?;
        for (key, value) in entries(&data)? {
            let split = key.len().checked_sub(8).ok_or(Error::Format)?;
            let tag = u64::from_le_bytes(key[split..].try_into().expect("eight bytes"));
            let value = match tag & 0xff {
                0 => None,
                1 => Some(value.as_slice()),
                _ => return Err(Error::Format),
            };
            newest.put(&key[..split], tag >> 8, value);
        }
    }
    Ok(())
}

fn block(bytes: &[u8], offset: u64, length: u64, budget: &mut usize) -> Result<Vec<u8>, Error> {
    let mut at = usize::try_from(offset).map_err(|_| Error::Format)?;
    let raw = slice(bytes, &mut at, length)?;
    let kind = *slice(bytes, &mut at, BLOCK_TRAILER as u64)?
        .first()
        .ok_or(Error::Format)?;
    match kind {
        0 => Ok(raw.to_vec()),
        1 => {
            let length = snap::raw::decompress_len(raw).map_err(|_| Error::Format)?;
            *budget = budget.checked_sub(length).ok_or(Error::TooLarge)?;
            snap::raw::Decoder::new()
                .decompress_vec(raw)
                .map_err(|_| Error::Format)
        }
        _ => Err(Error::Format),
    }
}

type Entry = (Vec<u8>, Vec<u8>);

/// The key/value entries of a table block, with shared key prefixes expanded.
fn entries(block: &[u8]) -> Result<Vec<Entry>, Error> {
    let count = block
        .len()
        .checked_sub(4)
        .map(|at| u32::from_le_bytes(block[at..].try_into().expect("four bytes")))
        .ok_or(Error::Format)?;
    let end = (count as usize)
        .checked_add(1)
        .and_then(|words| words.checked_mul(4))
        .and_then(|size| block.len().checked_sub(size))
        .ok_or(Error::Format)?;
    let mut result = Vec::new();
    let mut key = Vec::new();
    let mut at = 0;
    while at < end {
        let shared = usize::try_from(varint(block, &mut at)?).map_err(|_| Error::Format)?;
        let unshared = varint(block, &mut at)?;
        let length = varint(block, &mut at)?;
        if shared > key.len() {
            return Err(Error::Format);
        }
        key.truncate(shared);
        key.extend_from_slice(slice(block, &mut at, unshared)?);
        let value = slice(block, &mut at, length)?;
        if at > end {
            return Err(Error::Format);
        }
        result.push((key.clone(), value.to_vec()));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_varint(out: &mut Vec<u8>, mut value: u64) {
        while value >= 0x80 {
            out.push(value as u8 | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
    }

    fn internal(key: &[u8], sequence: u64, live: bool) -> Vec<u8> {
        let mut result = key.to_vec();
        result.extend_from_slice(&(sequence << 8 | u64::from(live)).to_le_bytes());
        result
    }

    fn table_block(entries: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut previous: &[u8] = &[];
        for (key, value) in entries {
            let shared = previous.iter().zip(key).take_while(|(a, b)| a == b).count();
            put_varint(&mut out, shared as u64);
            put_varint(&mut out, (key.len() - shared) as u64);
            put_varint(&mut out, value.len() as u64);
            out.extend_from_slice(&key[shared..]);
            out.extend_from_slice(value);
            previous = key;
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out
    }

    fn append_block(file: &mut Vec<u8>, block: &[u8], compress: bool) -> Vec<u8> {
        let offset = file.len();
        let (stored, kind) = if compress {
            (snap::raw::Encoder::new().compress_vec(block).unwrap(), 1)
        } else {
            (block.to_vec(), 0)
        };
        file.extend_from_slice(&stored);
        file.extend_from_slice(&[kind, 0, 0, 0, 0]);
        let mut handle = Vec::new();
        put_varint(&mut handle, offset as u64);
        put_varint(&mut handle, stored.len() as u64);
        handle
    }

    fn table_file(entries: &[(Vec<u8>, Vec<u8>)], compress: bool) -> Vec<u8> {
        let mut file = Vec::new();
        let data = append_block(&mut file, &table_block(entries), compress);
        let index = table_block(&[(entries.last().unwrap().0.clone(), data)]);
        let meta = append_block(&mut file, &table_block(&[]), false);
        let index = append_block(&mut file, &index, false);
        let mut footer = [meta, index].concat();
        footer.resize(40, 0);
        footer.extend_from_slice(&TABLE_MAGIC.to_le_bytes());
        file.extend_from_slice(&footer);
        file
    }

    fn live(newest: Newest) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut result: Vec<_> = newest
            .0
            .into_iter()
            .filter_map(|(key, (_, value))| Some((key, value?)))
            .collect();
        result.sort();
        result
    }

    #[test]
    fn raw_and_snappy_tables_yield_newest_live_values() {
        let entries = vec![
            (internal(b"alpha", 9, true), b"new".to_vec()),
            (internal(b"alpha", 3, true), b"old".to_vec()),
            (internal(b"alphabet", 4, false), Vec::new()),
            (internal(b"beta", 5, true), b"kept".to_vec()),
        ];
        for compress in [false, true] {
            let mut newest = Newest::default();
            let mut budget = 1 << 20;
            table(&table_file(&entries, compress), &mut budget, &mut newest).unwrap();
            assert_eq!(
                live(newest),
                vec![
                    (b"alpha".to_vec(), b"new".to_vec()),
                    (b"beta".to_vec(), b"kept".to_vec()),
                ]
            );
        }
    }

    #[test]
    fn unknown_block_compression_is_rejected() {
        let mut file = table_file(&[(internal(b"k", 1, true), b"v".to_vec())], false);
        let trailer = table_block(&[(internal(b"k", 1, true), b"v".to_vec())]).len();
        file[trailer] = 2;
        assert!(matches!(
            table(&file, &mut (1 << 20), &mut Newest::default()),
            Err(Error::Format)
        ));
    }

    fn log_record(kind: u8, data: &[u8]) -> Vec<u8> {
        let mut out = vec![0; 4];
        out.extend_from_slice(&(data.len() as u16).to_le_bytes());
        out.push(kind);
        out.extend_from_slice(data);
        out
    }

    fn write_batch(sequence: u64, entries: &[(&[u8], Option<&[u8]>)]) -> Vec<u8> {
        let mut out = sequence.to_le_bytes().to_vec();
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for (key, value) in entries {
            out.push(u8::from(value.is_some()));
            put_varint(&mut out, key.len() as u64);
            out.extend_from_slice(key);
            if let Some(value) = value {
                put_varint(&mut out, value.len() as u64);
                out.extend_from_slice(value);
            }
        }
        out
    }

    #[test]
    fn compaction_leftovers_and_obsolete_logs_are_not_imported() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let write = |name: &str, data: Vec<u8>| std::fs::write(dir.join(name), data).unwrap();
        write("CURRENT", b"MANIFEST-000009\n".to_vec());
        let mut manifest = log_record(1, &[2, 3, 7, 0, 2, 90, 0, 0]);
        manifest.extend(log_record(1, &[2, 8, 9, 6, 6, 0, 2, 7, 1, 7, 90, 0, 0]));
        write("MANIFEST-000009", manifest);
        for (name, key) in [("000002.ldb", "deleted"), ("000007.ldb", "live")] {
            write(
                name,
                table_file(&[(internal(key.as_bytes(), 1, true), vec![1])], false),
            );
        }
        for (name, key) in [
            ("000003.log", "obsolete"),
            ("000006.log", "previous"),
            ("000008.log", "active"),
            ("000010.log", "rotated"),
        ] {
            write(
                name,
                log_record(1, &write_batch(2, &[(key.as_bytes(), Some(&[2]))])),
            );
        }
        let entries = read(dir).unwrap();
        assert_eq!(entries.len(), 4);
        for key in ["live", "previous", "active", "rotated"] {
            assert!(entries.contains_key(key.as_bytes()));
        }
        write(
            "MANIFEST-000009",
            log_record(1, &[2, 8, 7, 0, 11, 90, 0, 0]),
        );
        assert!(read(dir).is_err());
    }

    #[test]
    fn log_tombstones_and_fragments_resolve_by_sequence() {
        let second = write_batch(10, &[(b"gone", None), (b"kept", Some(b"two"))]);
        let mut bytes = log_record(
            1,
            &write_batch(
                5,
                &[
                    (b"gone", Some(b"one")),
                    (b"kept", Some(b"one")),
                    (b"solo", Some(b"x")),
                ],
            ),
        );
        bytes.extend(log_record(2, &second[..7]));
        bytes.extend(log_record(4, &second[7..]));
        bytes.extend(log_record(2, b"unfinished"));
        let mut newest = Newest::default();
        records(&bytes, |record| batch(record, &mut newest)).unwrap();
        newest.put(b"solo", 1, Some(b"stale"));
        assert_eq!(
            live(newest),
            vec![
                (b"kept".to_vec(), b"two".to_vec()),
                (b"solo".to_vec(), b"x".to_vec()),
            ]
        );
    }
}
