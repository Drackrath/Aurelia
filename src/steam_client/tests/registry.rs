use super::*;
use windows_sys::Win32::System::Registry::{REG_DWORD, REG_SZ, RegDeleteKeyW, RegSetKeyValueW};

#[test]
fn reads_typed_values_from_an_isolated_user_key() {
    struct TestKey(Vec<u16>);
    impl Drop for TestKey {
        fn drop(&mut self) {
            // SAFETY: Only delete the unique test subkey, even if an assertion fails.
            unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, self.0.as_ptr()) };
        }
    }

    let path = format!(r"Software\AureliaTest-{:032x}", rand::random::<u128>());
    assert_eq!(read_dword(&path, "pid"), None);
    let key = TestKey(wide(&path));
    let pid = 0xfedcba98u32;
    let exe = r"C:\Juegos\日本語 🚀\Steam.exe";
    let text = wide(exe);

    // SAFETY: The keys and names are NUL-terminated. Both data buffers stay
    // valid for the call and their lengths are passed in bytes.
    unsafe {
        assert_eq!(
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.0.as_ptr(),
                wide("pid").as_ptr(),
                REG_DWORD,
                (&raw const pid).cast(),
                size_of_val(&pid) as u32,
            ),
            ERROR_SUCCESS
        );
        assert_eq!(
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.0.as_ptr(),
                wide("SteamExe").as_ptr(),
                REG_SZ,
                text.as_ptr().cast(),
                size_of_val(text.as_slice()) as u32,
            ),
            ERROR_SUCCESS
        );
    }

    assert_eq!(read_dword(&path, "pid"), Some(pid));
    assert_eq!(read_string(&path, "SteamExe").as_deref(), Some(exe));
    assert_eq!(read_string(&path, "Missing"), None);
    assert_eq!(read_dword(&path, "ActiveUser"), None);
    assert_eq!(read_dword(&path, "SteamExe"), None);
    assert_eq!(read_string(&path, "pid"), None);
}
