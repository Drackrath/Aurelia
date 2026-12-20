use super::*;
use crate::launch::stand_in_pe::tests::pe_fixture;

fn dll64() -> Vec<u8> {
    pe_fixture(0x8664, true, &[ENTRY_SYMBOL])
}

fn dll32() -> Vec<u8> {
    pe_fixture(0x014C, true, &[ENTRY_SYMBOL])
}

fn host() -> Vec<u8> {
    pe_fixture(0x8664, false, &[])
}

#[test]
fn single_dll_lands_by_machine() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("x.dll"), &dll32());
    let found = resolve("x.dll", dir.path(), dir.path()).unwrap();
    assert!(found.win32.is_some());
    assert!(found.win64.is_none() && found.sdk64.is_none());
}

#[test]
fn windows_gnu_target_dirs_are_searched() {
    let checkout = tempfile::tempdir().unwrap();
    let t = checkout.path().join("target");
    write(&t.join("release/libsteamclient.so"), &lib64());
    write(
        &t.join("x86_64-pc-windows-gnu/release/steamclient.dll"),
        &dll64(),
    );
    write(
        &t.join("x86_64-pc-windows-gnu/release/aureliaworks-host.exe"),
        &host(),
    );
    write(
        &t.join("i686-pc-windows-gnu/release/steamclient.dll"),
        &dll32(),
    );
    for input in [checkout.path(), t.as_path()] {
        let found = resolve(input.to_str().unwrap(), Path::new("/"), Path::new("/")).unwrap();
        assert!(found.sdk64.is_some());
        let win64 = found.win64.unwrap();
        assert!(win64.ends_with("x86_64-pc-windows-gnu/release/steamclient.dll"));
        let win32 = found.win32.unwrap();
        assert!(win32.ends_with("i686-pc-windows-gnu/release/steamclient.dll"));
        assert!(found.host.unwrap().ends_with("aureliaworks-host.exe"));
    }
}

#[test]
fn install_places_dlls_next_to_sdk_dirs() {
    let src = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir().unwrap();
    let t = src.path().join("target");
    write(&t.join("release/libsteamclient.so"), &lib64());
    write(
        &t.join("x86_64-pc-windows-gnu/release/steamclient.dll"),
        &dll64(),
    );
    write(
        &t.join("i686-pc-windows-gnu/release/steamclient.dll"),
        &dll32(),
    );
    write(
        &t.join("x86_64-pc-windows-gnu/release/aureliaworks-host.exe"),
        &host(),
    );
    let found = resolve(src.path().to_str().unwrap(), Path::new("/"), Path::new("/")).unwrap();
    let got = install(&found, dest.path()).unwrap();
    let d = dest.path();
    assert_eq!(got.sdk64, Some(d.join("sdk64/steamclient.so")));
    assert_eq!(got.win64, Some(d.join("win64/steamclient64.dll")));
    assert_eq!(got.win32, Some(d.join("win32/steamclient.dll")));
    assert_eq!(got.host, Some(d.join(HOST_INSTALL)));
    assert_eq!(
        std::fs::read(d.join("win32/steamclient.dll")).unwrap(),
        dll32()
    );
    for file in [&got.win64, &got.win32, &got.host].into_iter().flatten() {
        verify(file).unwrap();
    }
    // Installed layout resolves again.
    let again = resolve(d.to_str().unwrap(), Path::new("/"), Path::new("/")).unwrap();
    // Resolve canonicalizes; compare likewise.
    let canon =
        |p: &Option<std::path::PathBuf>| p.as_ref().map(|p| std::fs::canonicalize(p).unwrap());
    assert_eq!(canon(&again.win64), canon(&got.win64));
    assert_eq!(canon(&again.host), canon(&got.host));
}

#[test]
fn unrelated_exe_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("game.exe"), &host());
    let err = resolve("game.exe", dir.path(), dir.path()).unwrap_err();
    assert!(
        format!("{err:#}").contains("aureliaworks-host.exe"),
        "{err:#}"
    );
}
