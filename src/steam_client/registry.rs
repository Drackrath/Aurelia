//! Read Steam's per-user registry values without spawning a console process.
use std::path::PathBuf;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};

const STEAM: &str = r"Software\Valve\Steam";
const ACTIVE: &str = r"Software\Valve\Steam\ActiveProcess";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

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

fn read_string(key: &str, name: &str) -> Option<String> {
    let key = wide(key);
    let name = wide(name);
    let mut bytes = 0;
    // SAFETY: A null data pointer requests only the size in bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut bytes,
        )
    };
    if status != ERROR_SUCCESS || bytes == 0 {
        return None;
    }
    let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
    // SAFETY: The buffer holds at least the requested byte count. If the value
    // grew, RegGetValueW returns an error and we discard the buffer.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != ERROR_SUCCESS || !bytes.is_multiple_of(2) {
        return None;
    }
    let data = buf.get(..bytes as usize / 2)?;
    String::from_utf16(data.strip_suffix(&[0])?).ok()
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
