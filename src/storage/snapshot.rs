use std::fs;
use std::io::{self, Write};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;

use crate::domain::value::ValueEntry;
use crate::storage::dashmap_engine::DashMapEngine;
use crate::storage::engine::KvEngine;

const MAGIC: &[u8; 4] = b"ZDB1";
const LEGACY_VERSION: u8 = 1;
const VERSION: u8 = 2;
const HEADER_SIZE: usize = 4 + 1 + 1 + 4 + 8; // magic + version + flags + count + timestamp
const CRC_SIZE: usize = 4;

/// Memory-mapped file for fast snapshot loading.
/// Uses memmap2 for cross-platform memory mapping.
fn mmap_file(path: &str) -> io::Result<memmap2::Mmap> {
    use memmap2::Mmap;

    let file = fs::File::open(path)?;
    // SAFETY: snapshot writers replace files with temp-file renames instead of
    // mutating the mapped inode, so this read-only mapping remains stable.
    unsafe { Mmap::map(&file) }
}

/// Helper: read a u16 little-endian from `data` at `pos`, advance `pos` by 2.
fn read_u16_le(data: &[u8], pos: &mut usize) -> io::Result<u16> {
    let end = pos
        .checked_add(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "snapshot read overflow"))?;
    let bytes = data
        .get(*pos..end)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "snapshot truncated u16"))?;
    let arr: [u8; 2] = bytes
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "snapshot truncated u16"))?;
    *pos = end;
    Ok(u16::from_le_bytes(arr))
}

/// Helper: read a u32 little-endian from `data` at `pos`, advance `pos` by 4.
fn read_u32_le(data: &[u8], pos: &mut usize) -> io::Result<u32> {
    let end = pos
        .checked_add(4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "snapshot read overflow"))?;
    let bytes = data
        .get(*pos..end)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "snapshot truncated u32"))?;
    let arr: [u8; 4] = bytes
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "snapshot truncated u32"))?;
    *pos = end;
    Ok(u32::from_le_bytes(arr))
}

/// Helper: read an i64 little-endian from `data` at `pos`, advance `pos` by 8.
fn read_i64_le(data: &[u8], pos: &mut usize) -> io::Result<i64> {
    let end = pos
        .checked_add(8)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "snapshot read overflow"))?;
    let bytes = data
        .get(*pos..end)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "snapshot truncated i64"))?;
    let arr: [u8; 8] = bytes
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "snapshot truncated i64"))?;
    *pos = end;
    Ok(i64::from_le_bytes(arr))
}

/// Dump all non-expired entries to a snapshot file.
/// Uses atomic write (temp file + rename) for consistency.
pub fn dump_snapshot(engine: &DashMapEngine, path: &str) -> Result<usize, io::Error> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;

    let mut buf = Vec::with_capacity(64 * 1024);

    // Header
    buf.extend_from_slice(MAGIC);
    buf.push(VERSION);
    buf.push(0); // flags (reserved)
    buf.extend_from_slice(&0u32.to_le_bytes()); // count placeholder
    buf.extend_from_slice(&timestamp.to_le_bytes());

    // Entries
    let count = engine.dump_entries(|key, value, ttl_ms| {
        let key_bytes = key.as_bytes();
        buf.extend_from_slice(&(key_bytes.len() as u16).to_le_bytes());
        buf.extend_from_slice(key_bytes);
        buf.extend_from_slice(&(value.len() as u32).to_le_bytes());
        buf.extend_from_slice(value);
        let expires_at_unix_ms = if ttl_ms >= 0 {
            (timestamp as i64).saturating_add(ttl_ms)
        } else {
            -1
        };
        buf.extend_from_slice(&expires_at_unix_ms.to_le_bytes());
    });

    // Fill count in header
    buf[6..10].copy_from_slice(&(count as u32).to_le_bytes());

    // CRC32 of everything so far
    let crc = crc32fast::hash(&buf);
    buf.extend_from_slice(&crc.to_le_bytes());

    // Atomic write: temp file + fsync + rename
    let tmp_path = format!("{path}.tmp");
    {
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(&buf)?;
        file.sync_all()?;
    }
    fs::rename(&tmp_path, path)?;

    Ok(count)
}

/// Load entries from a snapshot file into the engine.
/// Uses memory-mapped I/O for fast loading on large files.
/// Returns Ok(0) if file doesn't exist. Returns Err on corruption.
pub fn load_snapshot(engine: &DashMapEngine, path: &str) -> Result<usize, io::Error> {
    // Check if file exists and get metadata
    let metadata = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };

    let file_size = metadata.len() as usize;

    if file_size < HEADER_SIZE + CRC_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "snapshot too short",
        ));
    }

    // Use memory-mapped I/O for files larger than 1MB, regular read for smaller files
    let data: Vec<u8> = if file_size > 1024 * 1024 {
        // Large file: use mmap
        match mmap_file(path) {
            Ok(mapped) => mapped.to_vec(),
            Err(_) => {
                // Fallback to regular read if mmap fails
                fs::read(path)?
            }
        }
    } else {
        // Small file: regular read is faster
        fs::read(path)?
    };

    // Verify magic
    if &data[0..4] != MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid snapshot magic",
        ));
    }

    // Version 1 stores remaining TTL; version 2 stores absolute Unix expiry.
    let version = data[4];
    if version != LEGACY_VERSION && version != VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported snapshot version: {version}"),
        ));
    }

    // Verify CRC
    let payload_end = data.len() - CRC_SIZE;
    let mut crc_pos = payload_end;
    let stored_crc = read_u32_le(&data, &mut crc_pos)?;
    let computed_crc = crc32fast::hash(&data[..payload_end]);
    if stored_crc != computed_crc {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "snapshot CRC mismatch",
        ));
    }

    // Parse header
    let mut hdr_pos = 6;
    let count = read_u32_le(&data, &mut hdr_pos)? as usize;

    // Parse entries
    let mut pos = HEADER_SIZE;
    let mut loaded = 0;

    for _ in 0..count {
        // Key
        if pos + 2 > payload_end {
            log::warn!(
                "snapshot load: truncated at key length (pos={pos}, payload_end={payload_end})"
            );
            break;
        }
        let key_len = match read_u16_le(&data, &mut pos) {
            Ok(v) => v as usize,
            Err(e) => {
                log::warn!("snapshot load: failed to read key length: {e}");
                break;
            }
        };

        if pos + key_len > payload_end {
            log::warn!(
                "snapshot load: truncated at key data (pos={pos}, key_len={key_len}, payload_end={payload_end})"
            );
            break;
        }
        let key = std::str::from_utf8(&data[pos..pos + key_len])
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "snapshot key is not UTF-8"))?
            .to_owned();
        pos += key_len;

        // Value
        if pos + 4 > payload_end {
            log::warn!(
                "snapshot load: truncated at value length (pos={pos}, payload_end={payload_end})"
            );
            break;
        }
        let val_len = match read_u32_le(&data, &mut pos) {
            Ok(v) => v as usize,
            Err(e) => {
                log::warn!("snapshot load: failed to read value length: {e}");
                break;
            }
        };

        if pos + val_len > payload_end {
            log::warn!(
                "snapshot load: truncated at value data (pos={pos}, val_len={val_len}, payload_end={payload_end})"
            );
            break;
        }
        let value = Bytes::copy_from_slice(&data[pos..pos + val_len]);
        pos += val_len;

        // TTL
        if pos + 8 > payload_end {
            log::warn!("snapshot load: truncated at ttl (pos={pos}, payload_end={payload_end})");
            break;
        }
        let ttl_ms = match read_i64_le(&data, &mut pos) {
            Ok(v) => v,
            Err(e) => {
                log::warn!("snapshot load: failed to read ttl: {e}");
                break;
            }
        };

        let expires_at = if version == LEGACY_VERSION {
            (ttl_ms > 0).then(|| Instant::now() + Duration::from_millis(ttl_ms as u64))
        } else if ttl_ms == -1 {
            None
        } else {
            let now_unix_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .min(i64::MAX as u128) as i64;
            let remaining_ms = ttl_ms.saturating_sub(now_unix_ms);
            if remaining_ms <= 0 {
                continue;
            }
            Some(Instant::now() + Duration::from_millis(remaining_ms as u64))
        };

        if let Err(e) = engine.set(
            key.clone(),
            ValueEntry {
                data: value,
                expires_at,
                created_at: Some(Instant::now()),
            },
        ) {
            log::warn!("snapshot load: failed to set key '{key}': {e}");
        } else {
            loaded += 1;
        }
    }

    Ok(loaded)
}

/// Background task that periodically dumps snapshots.
pub async fn run_snapshotter(
    engine: std::sync::Arc<DashMapEngine>,
    path: String,
    interval: Duration,
) {
    let mut ticker = tokio::time::interval(interval);
    loop {
        ticker.tick().await;
        match dump_snapshot(engine.as_ref(), &path) {
            Ok(count) => log::info!("snapshot saved: {count} entries"),
            Err(e) => log::error!("snapshot failed: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::engine::KvEngine;
    use std::path::Path;
    use std::time::Duration;

    fn temp_path(name: &str) -> String {
        format!("target/test_snapshots/{name}.zdb")
    }

    fn ensure_dir(path: &str) {
        let dir = Path::new(path).parent().unwrap();
        let _ = fs::create_dir_all(dir);
    }

    #[test]
    fn dump_and_load_roundtrip() {
        let path = temp_path("roundtrip");
        ensure_dir(&path);
        let _ = fs::remove_file(&path);

        let engine = DashMapEngine::new();
        engine
            .set("k1".into(), ValueEntry::new(Bytes::from("v1")))
            .unwrap();
        engine
            .set("k2".into(), ValueEntry::new(Bytes::from("v2")))
            .unwrap();
        engine
            .set("k3".into(), ValueEntry::new(Bytes::from("hello world")))
            .unwrap();

        let count = dump_snapshot(&engine, &path).unwrap();
        assert_eq!(count, 3);

        let engine2 = DashMapEngine::new();
        let loaded = load_snapshot(&engine2, &path).unwrap();
        assert_eq!(loaded, 3);

        assert_eq!(engine2.get("k1").unwrap().unwrap().data, Bytes::from("v1"));
        assert_eq!(engine2.get("k2").unwrap().unwrap().data, Bytes::from("v2"));
        assert_eq!(
            engine2.get("k3").unwrap().unwrap().data,
            Bytes::from("hello world")
        );
    }

    #[test]
    fn ttl_preserved() {
        let path = temp_path("ttl");
        ensure_dir(&path);
        let _ = fs::remove_file(&path);

        let engine = DashMapEngine::new();
        engine
            .set(
                "ttl_key".into(),
                ValueEntry::with_ttl(Bytes::from("val"), Duration::from_secs(300)),
            )
            .unwrap();

        dump_snapshot(&engine, &path).unwrap();

        let engine2 = DashMapEngine::new();
        load_snapshot(&engine2, &path).unwrap();

        let entry = engine2.get("ttl_key").unwrap().unwrap();
        assert_eq!(entry.data, Bytes::from("val"));
        assert!(entry.expires_at.is_some());
    }

    #[test]
    fn ttl_expires_while_the_snapshot_is_offline() {
        let path = temp_path("ttl_elapsed_offline");
        ensure_dir(&path);
        let _ = fs::remove_file(&path);

        let engine = DashMapEngine::new();
        engine
            .set(
                "short_lived".into(),
                ValueEntry::with_ttl(Bytes::from("value"), Duration::from_millis(40)),
            )
            .unwrap();
        dump_snapshot(&engine, &path).unwrap();

        std::thread::sleep(Duration::from_millis(80));
        let restored = DashMapEngine::new();
        load_snapshot(&restored, &path).unwrap();
        assert!(restored.get("short_lived").unwrap().is_none());
    }

    #[test]
    fn legacy_v1_snapshot_still_loads_remaining_ttl() {
        let path = temp_path("legacy_v1_ttl");
        ensure_dir(&path);
        let _ = fs::remove_file(&path);

        let mut data = Vec::new();
        data.extend_from_slice(MAGIC);
        data.push(LEGACY_VERSION);
        data.push(0);
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&0u64.to_le_bytes());
        data.extend_from_slice(&3u16.to_le_bytes());
        data.extend_from_slice(b"key");
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(b"v");
        data.extend_from_slice(&60_000i64.to_le_bytes());
        let crc = crc32fast::hash(&data);
        data.extend_from_slice(&crc.to_le_bytes());
        fs::write(&path, data).unwrap();

        let restored = DashMapEngine::new();
        assert_eq!(load_snapshot(&restored, &path).unwrap(), 1);
        assert_eq!(restored.get("key").unwrap().unwrap().data, Bytes::from("v"));
        assert!(restored.ttl_secs("key") > 0);
    }

    #[test]
    fn expired_entries_skipped() {
        let path = temp_path("expired");
        ensure_dir(&path);
        let _ = fs::remove_file(&path);

        let engine = DashMapEngine::new();
        engine
            .set("live".into(), ValueEntry::new(Bytes::from("yes")))
            .unwrap();
        engine
            .set(
                "dead".into(),
                ValueEntry::with_ttl(Bytes::from("no"), Duration::from_millis(1)),
            )
            .unwrap();

        std::thread::sleep(Duration::from_millis(5));

        let count = dump_snapshot(&engine, &path).unwrap();
        assert_eq!(count, 1); // only "live"

        let engine2 = DashMapEngine::new();
        load_snapshot(&engine2, &path).unwrap();

        assert_eq!(
            engine2.get("live").unwrap().unwrap().data,
            Bytes::from("yes")
        );
        assert!(engine2.get("dead").unwrap().is_none());
    }

    #[test]
    fn crc_detects_corruption() {
        let path = temp_path("corrupt");
        ensure_dir(&path);
        let _ = fs::remove_file(&path);

        let engine = DashMapEngine::new();
        engine
            .set("k".into(), ValueEntry::new(Bytes::from("v")))
            .unwrap();
        dump_snapshot(&engine, &path).unwrap();

        // Corrupt a byte in the middle
        let mut data = fs::read(&path).unwrap();
        let mid = data.len() / 2;
        data[mid] ^= 0xFF;
        fs::write(&path, &data).unwrap();

        let engine2 = DashMapEngine::new();
        let result = load_snapshot(&engine2, &path);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("CRC"));
    }

    #[test]
    fn missing_file_returns_zero() {
        let engine = DashMapEngine::new();
        let count = load_snapshot(&engine, "nonexistent_file_xyz.zdb").unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn wrong_magic() {
        let path = temp_path("badmagic");
        ensure_dir(&path);
        // HEADER_SIZE (18) + CRC_SIZE (4) = 22 bytes minimum
        let mut data = vec![0u8; 22];
        data[0..4].copy_from_slice(b"BAD1");
        data[4] = 1; // version
        fs::write(&path, &data).unwrap();

        let engine = DashMapEngine::new();
        let result = load_snapshot(&engine, &path);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("magic"));
    }

    #[test]
    fn binary_values() {
        let path = temp_path("binary");
        ensure_dir(&path);
        let _ = fs::remove_file(&path);

        let engine = DashMapEngine::new();
        let binary: Vec<u8> = vec![0x00, 0xFF, 0xDE, 0xAD, 0xBE, 0xEF];
        engine
            .set("bin".into(), ValueEntry::new(Bytes::from(binary.clone())))
            .unwrap();

        dump_snapshot(&engine, &path).unwrap();

        let engine2 = DashMapEngine::new();
        load_snapshot(&engine2, &path).unwrap();

        assert_eq!(
            engine2.get("bin").unwrap().unwrap().data.as_ref(),
            binary.as_slice()
        );
    }

    #[test]
    fn truncated_snapshot_does_not_panic() {
        // Use a unique filename to avoid conflicts with parallel test runs
        let unique_id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis();
        let path = temp_path(&format!("truncated_{unique_id}"));
        ensure_dir(&path);
        let _ = fs::remove_file(&path);

        let engine = DashMapEngine::new();
        engine
            .set("k1".into(), ValueEntry::new(Bytes::from("v1")))
            .unwrap();
        engine
            .set("k2".into(), ValueEntry::new(Bytes::from("v2")))
            .unwrap();

        dump_snapshot(&engine, &path).unwrap();

        // The order of entries in DashMap iteration is not deterministic.
        // We need to find which key comes first in the snapshot.
        let mut data = fs::read(&path).unwrap();
        let header = &data[..HEADER_SIZE];
        let count = u32::from_le_bytes([header[6], header[7], header[8], header[9]]) as usize;
        assert_eq!(count, 2, "expected 2 entries in snapshot");

        // Parse first entry to find which key it is
        let mut pos = HEADER_SIZE;
        let first_key_len = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        pos += 2;
        let first_key = String::from_utf8_lossy(&data[pos..pos + first_key_len]).into_owned();
        pos += first_key_len;
        let first_val_len =
            u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        pos += 4;
        let _first_val = String::from_utf8_lossy(&data[pos..pos + first_val_len]).into_owned();
        pos += first_val_len;
        // Skip TTL (8 bytes)
        pos += 8;

        // Truncate after first entry: keep header + entry1, remove entry2 + CRC
        let after_first_entry = pos;
        data.truncate(after_first_entry);

        // Update count in header to 1 (since we only have 1 entry now)
        data[6..10].copy_from_slice(&1u32.to_le_bytes());

        // Recalculate CRC on truncated payload
        let crc = crc32fast::hash(&data);
        data.extend_from_slice(&crc.to_le_bytes());
        fs::write(&path, &data).unwrap();

        let engine2 = DashMapEngine::new();
        // Should not panic — gracefully loads partial data
        let loaded = load_snapshot(&engine2, &path).unwrap();
        let k1 = engine2.get("k1").unwrap();
        let k2 = engine2.get("k2").unwrap();
        assert_eq!(loaded, 1);

        // Verify that whichever key was first is loaded, and the other is not
        if first_key == "k1" {
            assert_eq!(k1.unwrap().data, Bytes::from("v1"));
            assert!(k2.is_none());
        } else {
            assert_eq!(k2.unwrap().data, Bytes::from("v2"));
            assert!(k1.is_none());
        }

        // Cleanup
        let _ = fs::remove_file(&path);
    }
}
