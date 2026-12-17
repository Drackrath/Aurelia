//! Does a game want Steam running?

use std::io::Read;
use std::path::Path;

/// Steamworks API library file names.
const STEAMWORKS_LIBS: [&str; 4] = [
    "steam_api.dll",
    "steam_api64.dll",
    "libsteam_api.so",
    "libsteam_api.dylib",
];
/// Folder depth searched.
const MAX_DEPTH: usize = 5;
/// Entries visited at most.
const MAX_ENTRIES: usize = 20_000;
/// Executables checked for SteamStub.
const MAX_EXES: usize = 32;
/// PE header bytes read.
const PE_HEADER_BYTES: u64 = 8192;

/// Why the game wants Steam.
///
/// `steamworks`: ships the Steamworks API.
/// `steamstub`: an exe has SteamStub DRM.
pub fn steam_wanted_reason(install_dir: &Path) -> Option<&'static str> {
    let mut exes = 0;
    let mut stub = false;
    let walk = walkdir::WalkDir::new(install_dir).max_depth(MAX_DEPTH);
    for entry in walk.into_iter().take(MAX_ENTRIES).filter_map(Result::ok) {
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if STEAMWORKS_LIBS.contains(&name.as_str()) {
            return Some("steamworks");
        }
        if !stub && exes < MAX_EXES && name.ends_with(".exe") {
            exes += 1;
            stub = has_steamstub(entry.path());
        }
    }
    stub.then_some("steamstub")
}

/// SteamStub adds a `.bind` section.
fn has_steamstub(exe: &Path) -> bool {
    let mut head = Vec::new();
    let read =
        std::fs::File::open(exe).and_then(|f| f.take(PE_HEADER_BYTES).read_to_end(&mut head));
    read.is_ok() && pe_section_names(&head).iter().any(|n| n == ".bind")
}

/// Section names from PE headers.
pub(crate) fn pe_section_names(bytes: &[u8]) -> Vec<String> {
    let u16_at = |at: usize| {
        bytes
            .get(at..at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]) as usize)
    };
    let u32_at = |at: usize| {
        bytes
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    if bytes.get(..2) != Some(b"MZ") {
        return Vec::new();
    }
    let Some(pe) = u32_at(0x3c) else {
        return Vec::new();
    };
    if bytes.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Vec::new();
    }
    let (Some(count), Some(optional)) = (u16_at(pe + 6), u16_at(pe + 20)) else {
        return Vec::new();
    };
    let table = pe + 24 + optional;
    (0..count)
        .map_while(|i| bytes.get(table + i * 40..table + i * 40 + 8))
        .map(|raw| {
            let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
            String::from_utf8_lossy(&raw[..end]).into_owned()
        })
        .collect()
}
