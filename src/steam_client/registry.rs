//! Read Steam's per-user registry values without spawning a console process.
use std::path::PathBuf;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};

use crate::core::steam_registry::{STEAM, read_string, wide};
const ACTIVE: &str = r"Software\Valve\Steam\ActiveProcess";

pub(super) fn steam_pid() -> Option<u32> {
    read_dword(ACTIVE, "pid").or_else(|| read_dword(STEAM, "SteamPID"))
}

pub(super) fn active_user() -> Option<u32> {
    read_dword(ACTIVE, "ActiveUser")
}

fn read_dword(key: &str, name: &str) -> Option<u32> {
    let mut value = 0u32;
    let mut bytes = size_of::<u32>() as u32;
    // SAFETY: Both strings are NUL-terminated and the buffer is one writable DWORD.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut value).cast(),
            &mut bytes,
        )
    };
    (status == ERROR_SUCCESS && bytes as usize == size_of::<u32>()).then_some(value)
}

/// Resolve the path to `steam.exe` (Windows).
pub(super) fn steam_exe_path() -> Option<PathBuf> {
    if let Some(raw) = read_string(STEAM, "SteamExe") {
        let path = PathBuf::from(raw.replace('/', "\\"));
        if path.exists() {
            return Some(path);
        }
    }
    let fallback = PathBuf::from(r"C:\Program Files (x86)\Steam\steam.exe");
    fallback.exists().then_some(fallback)
}

#[cfg(test)]
#[path = "tests/registry.rs"]
mod tests;
