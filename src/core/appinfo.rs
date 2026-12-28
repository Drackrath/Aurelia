//! The Steam client's app metadata cache.
//!
//! Older clients keep every app in `appcache/appinfo.vdf` (up to v41). Since late
//! 2026 the client splits it into 256 files, `appcache/appinfo/appinfo_XX.vdf`
//! (v42), and deletes the old one. The app data itself is unchanged, so each new
//! file is rewritten in memory as a v41 file that the existing parsers read.
//!
//! Format reference: <https://github.com/xPaw/SteamAppInfo>.

use std::path::{Path, PathBuf};

const MAGIC_V41: u32 = 0x0756_4429;
const MAGIC_V42: u32 = 0x0756_442A;
const SHARD_COUNT: u32 = 256;
/// Eleven `u32` header fields.
const SHARD_HEADER: usize = 44;
/// Index fields before the summary.
const INDEX_HEAD: usize = 16;
/// Summary fields a v41 entry needs.
const SUMMARY_HEAD: usize = 37;
/// The parser wants a full entry header.
const TRAILING_PAD: usize = 68;

/// Which file holds `app_id`.
pub fn shard_of(app_id: u32) -> u32 {
    // MurmurHash3's finalizer.
    let mut h = app_id;
    h ^= h >> 16;
    h = h.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 13;
    h = h.wrapping_mul(0xC2B2_AE35);
    h ^= h >> 16;
    h % SHARD_COUNT
}

/// Cache files covering `app_ids`.
///
/// Each is a complete pre-v42 `appinfo.vdf`; empty when Steam has none.
pub fn read_for_apps(steam_root: &Path, app_ids: &[u32]) -> Vec<Vec<u8>> {
    let mut shards: Vec<u32> = app_ids.iter().map(|&id| shard_of(id)).collect();
    shards.sort_unstable();
    shards.dedup();
    read(steam_root, shards)
}

/// Cache files covering every app.
///
/// Each is a complete pre-v42 `appinfo.vdf`; empty when Steam has none.
pub fn read_all(steam_root: &Path) -> Vec<Vec<u8>> {
    read(steam_root, 0..SHARD_COUNT)
}

fn read(steam_root: &Path, shards: impl IntoIterator<Item = u32>) -> Vec<Vec<u8>> {
    let appcache = steam_root.join("appcache");
    let found: Vec<Vec<u8>> = shards
        .into_iter()
        .filter_map(|shard| {
            let path = shard_path(&appcache, shard);
            let bytes = std::fs::read(&path).ok()?;
            let converted = shard_to_v41(&bytes);
            if converted.is_none() {
                tracing::warn!("unreadable Steam app cache file {}", path.display());
            }
            converted
        })
        .collect();
    if !found.is_empty() {
        return found;
    }
    // Clients before v42.
    std::fs::read(appcache.join("appinfo.vdf"))
        .ok()
        .filter(|bytes| !bytes.is_empty())
        .into_iter()
        .collect()
}

fn shard_path(appcache: &Path, shard: u32) -> PathBuf {
    appcache
        .join("appinfo")
        .join(format!("appinfo_{shard:02x}.vdf"))
}

/// Rewrite one v42 file as v41.
fn shard_to_v41(bytes: &[u8]) -> Option<Vec<u8>> {
    if u32_at(bytes, 0)? != MAGIC_V42 {
        return None;
    }
    let field = |n: usize| u32_at(bytes, n * 4);
    let size = |n: usize| usize::try_from(field(n)?).ok();
    let app_count = field(4)?;
    let string_count = field(6)?;
    let (index, rest) = bytes.get(SHARD_HEADER..)?.split_at_checked(size(5)?)?;
    let (strings, rest) = rest.split_at_checked(size(7)?)?;
    let data = rest.get(..size(8)?)?;

    let mut out = Vec::with_capacity(bytes.len());
    out.extend(MAGIC_V41.to_le_bytes());
    out.extend(field(1)?.to_le_bytes());
    // Patched once the length is known.
    out.extend(0i64.to_le_bytes());

    let mut at = 0usize;
    for _ in 0..app_count {
        let app_id = u32_at(index, at)?;
        let offset = usize::try_from(u32_at(index, at + 4)?).ok()?;
        let len = usize::try_from(u32_at(index, at + 8)?).ok()?;
        let summary_len = usize::try_from(u32_at(index, at + 12)?).ok()?;
        let summary = index.get(at + INDEX_HEAD..)?.get(..summary_len)?;
        at += INDEX_HEAD + summary_len;
        // Binary SHA-1, then the KeyValues.
        let body = data.get(offset..)?.get(..len)?;
        if body.is_empty() {
            continue;
        }
        let head = summary.get(..SUMMARY_HEAD)?;
        let (change, head) = head.split_at(4);
        let (updated, head) = head.split_at(4);
        let (token, head) = head.split_at(8);
        let (prerelease, sha1) = head.split_at(1);
        let state: u32 = if prerelease == [1] { 1 } else { 2 };

        let entry_len = 4 + 4 + 8 + 20 + 4 + body.len();
        out.extend(app_id.to_le_bytes());
        out.extend(u32::try_from(entry_len).ok()?.to_le_bytes());
        out.extend(state.to_le_bytes());
        for part in [updated, token, sha1, change, body] {
            out.extend(part);
        }
    }
    out.extend(0u32.to_le_bytes());

    let table = i64::try_from(out.len()).ok()?;
    out[8..16].copy_from_slice(&table.to_le_bytes());
    out.extend(string_count.to_le_bytes());
    out.extend(strings);
    out.extend([0; TRAILING_PAD]);
    Some(out)
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..)?.get(..4)?;
    Some(u32::from_le_bytes(slice.try_into().ok()?))
}

#[cfg(test)]
pub(crate) mod tests;
