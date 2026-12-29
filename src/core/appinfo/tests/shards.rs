use super::super::*;
use std::path::Path;

/// Binary KeyValues builder with interned keys.
#[derive(Default)]
pub(crate) struct Kv {
    strings: Vec<String>,
    bytes: Vec<u8>,
}

impl Kv {
    fn key(&mut self, kind: u8, key: &str) {
        let at = self.strings.iter().position(|s| s == key);
        let at = at.unwrap_or_else(|| {
            self.strings.push(key.to_string());
            self.strings.len() - 1
        });
        self.bytes.push(kind);
        self.bytes.extend((at as u32).to_le_bytes());
    }

    /// Nested objects ending in one string.
    pub(crate) fn text(mut self, path: &[&str], value: &str) -> Self {
        let (last, parents) = path.split_last().unwrap();
        for parent in parents {
            self.key(0, parent);
        }
        self.key(1, last);
        self.bytes.extend(value.as_bytes());
        self.bytes.push(0);
        self.bytes.extend(vec![8; parents.len()]);
        self
    }
}

/// Write a v42 file with one app.
pub(crate) fn write_shard(steam_root: &Path, app_id: u32, mut kv: Kv) {
    kv.bytes.push(8);
    let mut data = vec![0xAA; 20];
    data.extend(&kv.bytes);

    let mut summary = Vec::new();
    summary.extend(7u32.to_le_bytes());
    summary.extend(9u32.to_le_bytes());
    summary.extend(11u64.to_le_bytes());
    summary.push(0);
    summary.extend([0xBB; 20]);
    // Trailing fields we ignore.
    summary.extend([0; 30]);

    let mut index = Vec::new();
    for value in [app_id, 0, data.len() as u32, summary.len() as u32] {
        index.extend(value.to_le_bytes());
    }
    index.extend(summary);

    let mut strings = Vec::new();
    for s in &kv.strings {
        strings.extend(s.as_bytes());
        strings.push(0);
    }

    let shard = shard_of(app_id);
    let mut file = Vec::new();
    for value in [
        MAGIC_V42,
        1,
        shard,
        SHARD_COUNT,
        1,
        index.len() as u32,
        kv.strings.len() as u32,
        strings.len() as u32,
        data.len() as u32,
        0,
        0,
    ] {
        file.extend(value.to_le_bytes());
    }
    file.extend(index);
    file.extend(strings);
    file.extend(data);

    let path = shard_path(&steam_root.join("appcache"), shard);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, file).unwrap();
}

fn app(name: &str) -> Kv {
    Kv::default().text(&["appinfo", "common", "name"], name)
}

#[test]
fn shard_numbers_match_the_steam_client() {
    // Taken from a real appcache.
    assert_eq!(shard_of(70), 0x54);
    assert_eq!(shard_of(427520), 0xcc);
    assert_eq!(shard_of(891390), 0xa1);
}

#[test]
fn shard_reads_as_v41() {
    let tmp = tempfile::tempdir().unwrap();
    write_shard(tmp.path(), 730, app("Test Game"));
    let files = read_for_apps(tmp.path(), &[730]);
    assert_eq!(files.len(), 1);
    let vdf = steam_vdf_parser::parse_appinfo(&files[0]).unwrap();
    let name = ["730", "appinfo", "common", "name"]
        .iter()
        .try_fold(vdf.value(), |node, key| node.as_obj()?.get(key))
        .and_then(|v| v.as_str());
    assert_eq!(name, Some("Test Game"));
}

#[test]
fn only_the_needed_shards_are_read() {
    let tmp = tempfile::tempdir().unwrap();
    write_shard(tmp.path(), 70, app("Half-Life"));
    write_shard(tmp.path(), 730, app("Test Game"));
    assert_ne!(shard_of(70), shard_of(730));
    assert_eq!(read_for_apps(tmp.path(), &[730, 730]).len(), 1);
    assert_eq!(read_all(tmp.path()).len(), 2);
}

#[test]
fn shards_win_over_the_old_file() {
    let tmp = tempfile::tempdir().unwrap();
    let old = tmp.path().join("appcache/appinfo.vdf");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, b"").unwrap();
    assert!(read_all(tmp.path()).is_empty());

    std::fs::write(&old, b"old").unwrap();
    assert_eq!(read_all(tmp.path()), [b"old".to_vec()]);
    assert_eq!(read_for_apps(tmp.path(), &[730]), [b"old".to_vec()]);

    write_shard(tmp.path(), 730, app("Test Game"));
    let files = read_all(tmp.path());
    assert_eq!(files.len(), 1);
    assert_ne!(files[0], b"old");
}

#[test]
fn truncated_shard_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    write_shard(tmp.path(), 730, app("Test Game"));
    let path = shard_path(&tmp.path().join("appcache"), shard_of(730));
    let bytes = std::fs::read(path).unwrap();
    assert!(shard_to_v41(&bytes).is_some());
    for len in 0..bytes.len() {
        assert_eq!(shard_to_v41(&bytes[..len]), None, "{len}");
    }
}
