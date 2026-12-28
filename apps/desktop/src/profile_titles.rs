//! Public application names from Steam's sharded appinfo cache (format 0x2a).
//! Cached names describe apps, including DLC and tools, regardless of ownership.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

const HEADER: usize = 44;
const ROW: usize = 80;
const MAX_FILE: u64 = 4 << 20;
const MAX_TITLES: usize = 65_536;

pub(crate) fn read(root: &Path) -> HashMap<u32, String> {
    let dir = root.join("appcache").join("appinfo");
    let mut titles = HashMap::new();
    if !dir.is_dir() {
        return titles;
    }
    let mut remaining = 64_u64 << 20;
    let mut bytes = Vec::new();
    for shard in 0..256_u32 {
        if remaining < HEADER as u64 || titles.len() >= MAX_TITLES {
            break;
        }
        let Ok(file) = File::open(dir.join(format!("appinfo_{shard:02x}.vdf"))) else {
            continue;
        };
        let cap = remaining.min(MAX_FILE);
        if !file.metadata().is_ok_and(|m| m.is_file() && m.len() <= cap) {
            continue;
        }
        bytes.clear();
        let result = file.take(cap + 1).read_to_end(&mut bytes);
        remaining = remaining.saturating_sub(bytes.len() as u64);
        if result.is_ok() && bytes.len() as u64 <= cap {
            let _ = parse_shard(&bytes, shard, &mut titles);
        }
    }
    titles
}

fn word(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn parse_shard(data: &[u8], shard: u32, titles: &mut HashMap<u32, String>) -> Option<()> {
    let (header, rest) = data.split_at_checked(HEADER)?;
    if word(header, 0)? != 0x0756_442a
        || word(header, 4)? != 1
        || word(header, 8)? != shard
        || word(header, 12)? != 256
    {
        return None;
    }
    let count = word(header, 16)? as usize;
    let key_count = word(header, 24)? as usize;
    if count > 4096 || key_count > 65_536 || word(header, 20)? as usize != count * ROW {
        return None;
    }
    let (rows, rest) = rest.split_at_checked(count * ROW)?;
    let (names, payload) = rest.split_at_checked(word(header, 28)? as usize)?;
    if payload.len() != word(header, 32)? as usize {
        return None;
    }
    let keys: Vec<_> = names
        .strip_suffix(&[0])?
        .split(|&b| b == 0)
        .take(key_count + 1)
        .collect();
    if keys.len() != key_count {
        return None;
    }

    for row in rows.chunks_exact(ROW) {
        if titles.len() >= MAX_TITLES {
            break;
        }
        // Only the first three public index fields are needed.
        let id = word(row, 0)?;
        let offset = word(row, 4)? as usize;
        let length = word(row, 8)? as usize;
        let Some(record) = payload.get(offset..).and_then(|p| p.get(..length)) else {
            continue;
        };
        // Skip the record's 20-byte prefix. The name is near the start of common.
        let Some(kv) = record.get(20..record.len().min(20 + 4096)) else {
            continue;
        };
        if let Some(name) = title(kv, &keys, id) {
            titles.entry(id).or_insert_with(|| name.to_owned());
        }
    }
    Some(())
}

fn title<'a>(kv: &'a [u8], keys: &[&[u8]], id: u32) -> Option<&'a str> {
    let key = |at| keys.get(word(kv, at)? as usize).copied();
    // Binary KeyValues with a one-byte type and a 32-bit key-table index.
    if id == 0
        || *kv.first()? != 0
        || key(1)? != b"appinfo"
        || *kv.get(5)? != 2
        || key(6)? != b"appid"
        || word(kv, 10)? != id
        || *kv.get(14)? != 0
        || key(15)? != b"common"
    {
        return None;
    }
    let mut pos = 19;
    for _ in 0..128 {
        let kind = *kv.get(pos)?;
        let field = key(pos + 1)?;
        pos += 5;
        match kind {
            1 => {
                let bytes = kv.get(pos..)?.split(|&b| b == 0).next()?;
                pos += bytes.len() + 1;
                if pos > kv.len() {
                    return None;
                }
                if field == b"name" {
                    let name = std::str::from_utf8(bytes).ok()?.trim();
                    return (!name.is_empty()
                        && name.len() <= 512
                        && !name.chars().any(char::is_control))
                    .then_some(name);
                }
            }
            2 | 3 | 4 | 6 => pos += 4,
            7 | 10 => pos += 8,
            // Never scan into nested objects or past the end of common.
            _ => return None,
        }
    }
    None
}

// Do not retain friends, launch options or other offline account data.
pub(crate) fn library(id: u64) -> HashMap<u32, String> {
    let Some(cache) = client::offline::load_account(id).filter(|a| a.steam_id == id) else {
        return HashMap::new();
    };
    cache
        .apps
        .into_iter()
        .filter(|a| {
            matches!(
                a.kind.as_str(),
                "game" | "demo" | "application" | "software" | ""
            )
        })
        .filter(|a| a.app_id != 0 && useful_name(&a.name))
        .map(|a| (a.app_id, a.name))
        .collect()
}

pub(crate) fn useful_name(s: &str) -> bool {
    !s.trim().is_empty() && !s.starts_with("appid_") && !s.chars().all(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<u8> {
        let keys = b"appinfo\0appid\0common\0name\0type\0";
        let mut record = vec![0; 20];
        record.extend_from_slice(b"\x00\0\0\0\0\x02\x01\0\0\0\x2a\0\0\0\x00\x02\0\0\0");
        record.extend_from_slice(b"\x01\x04\0\0\0Game\0\x01\x03\0\0\0");
        record.extend_from_slice("Étoiles\0\x08\x08".as_bytes());
        let mut data = Vec::new();
        for value in [
            0x0756_442a,
            1,
            0,
            256,
            1,
            ROW as u32,
            5,
            keys.len() as u32,
            record.len() as u32,
            0,
            0,
        ] {
            data.extend(value.to_le_bytes());
        }
        data.extend(42_u32.to_le_bytes());
        data.extend(0_u32.to_le_bytes());
        data.extend((record.len() as u32).to_le_bytes());
        data.resize(HEADER + ROW, 0);
        data.extend_from_slice(keys);
        data.extend(record);
        data
    }

    #[test]
    fn reads_only_matching_public_names() {
        let mut data = fixture();
        let mut out = HashMap::new();
        parse_shard(&data, 0, &mut out).unwrap();
        assert_eq!(out.get(&42).map(String::as_str), Some("Étoiles"));
        out.clear();
        data[HEADER] = 43;
        parse_shard(&data, 0, &mut out).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn rejects_truncated_data_and_bad_offsets() {
        let mut data = fixture();
        let mut out = HashMap::new();
        for len in 0..data.len() {
            let _ = parse_shard(&data[..len], 0, &mut out);
        }
        data[HEADER + 4..HEADER + 8].fill(0xff);
        let _ = parse_shard(&data, 0, &mut out);
        assert!(out.is_empty());
    }
}
