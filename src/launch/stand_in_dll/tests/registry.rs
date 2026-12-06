use super::*;

const USER_REG: &str = r#"WINE REGISTRY Version 2
;; All keys relative to \\User\\S-1-5-21-0-0-0-1000

#arch=win64

[Software\\Valve\\Steam] 1700000000
#time=1da0000000000000
"SteamPath"="C:\\Program Files (x86)\\Steam"

[Software\\Valve\\Steam\\ActiveProcess] 1700000001
#time=1da0000000000001
"ActiveUser"=dword:0000002a
"pid"=dword:00000020
"SteamClientDll64"="C:\\Program Files (x86)\\Steam\\steamclient64.dll"
"Odd \"name\""="a\"b"
"Blob"=hex:01,02

[Software\\Wine] 1700000002
"Version"="win10"
"#;

#[test]
fn reads_one_key_from_user_reg() {
    let got = read_user_reg(USER_REG, ACTIVE_PROCESS_KEY);
    assert_eq!(got.get("activeuser"), Some(&RegValue::Dword(42)));
    assert_eq!(got.get("pid"), Some(&RegValue::Dword(0x20)));
    assert_eq!(
        got.get("steamclientdll64"),
        Some(&RegValue::Sz(
            r"C:\Program Files (x86)\Steam\steamclient64.dll".into()
        ))
    );
    assert_eq!(got.get("odd \"name\""), Some(&RegValue::Sz("a\"b".into())));
    assert_eq!(got.get("blob"), Some(&RegValue::Raw("hex:01,02".into())));
    // Other keys stay out.
    assert!(!got.contains_key("steampath"));
    assert!(!got.contains_key("version"));
}

#[test]
fn key_match_ignores_case() {
    let got = read_user_reg(USER_REG, r"software\valve\steam\activeprocess");
    assert_eq!(got.get("pid"), Some(&RegValue::Dword(0x20)));
    assert!(read_user_reg("", ACTIVE_PROCESS_KEY).is_empty());
}

#[test]
fn reg_file_sets_and_deletes() {
    let text = reg_file(
        ACTIVE_PROCESS_KEY,
        &[
            (
                "SteamClientDll64",
                Some(RegValue::Sz(r"C:\aw\a.dll".into())),
            ),
            ("ActiveUser", Some(RegValue::Dword(42))),
            ("Universe", None),
        ],
    );
    assert_eq!(
        text,
        "REGEDIT4\r\n\r\n\
         [HKEY_CURRENT_USER\\Software\\Valve\\Steam\\ActiveProcess]\r\n\
         \"SteamClientDll64\"=\"C:\\\\aw\\\\a.dll\"\r\n\
         \"ActiveUser\"=dword:0000002a\r\n\
         \"Universe\"=-\r\n\r\n"
    );
}

#[test]
fn launch_values_follow_installed_dlls() {
    let both = WineLibs {
        win64: Some("a".into()),
        win32: Some("b".into()),
        host: None,
    };
    let set = launch_values(&both, Some(7));
    assert_eq!(
        set,
        vec![
            (
                "SteamClientDll",
                RegValue::Sz(r"C:\aureliaworks\steamclient.dll".into())
            ),
            (
                "SteamClientDll64",
                RegValue::Sz(r"C:\aureliaworks\steamclient64.dll".into())
            ),
            ("Universe", RegValue::Sz("Public".into())),
            ("ActiveUser", RegValue::Dword(7)),
        ]
    );
    let only64 = WineLibs {
        win64: Some("a".into()),
        ..WineLibs::default()
    };
    let names: Vec<_> = launch_values(&only64, None)
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    assert_eq!(names, vec!["SteamClientDll64", "Universe"]);
}

#[test]
fn restore_puts_back_or_deletes() {
    let previous = read_user_reg(USER_REG, ACTIVE_PROCESS_KEY);
    let libs = WineLibs {
        win64: Some("a".into()),
        win32: Some("b".into()),
        host: None,
    };
    let set = launch_values(&libs, Some(7));
    let restore = restore_values(&previous, &set);
    assert_eq!(restore[0], ("SteamClientDll", None));
    assert_eq!(
        restore[1],
        (
            "SteamClientDll64",
            Some(RegValue::Sz(
                r"C:\Program Files (x86)\Steam\steamclient64.dll".into()
            ))
        )
    );
    assert_eq!(restore[2], ("Universe", None));
    assert_eq!(restore[3], ("ActiveUser", Some(RegValue::Dword(42))));
}
