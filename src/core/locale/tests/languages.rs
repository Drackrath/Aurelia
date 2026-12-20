use super::super::*;

fn lang_cc(raw: &str) -> (String, String) {
    let l = parse_locale(raw).unwrap_or_else(|| panic!("should parse {raw}"));
    (steam_language(&l).to_string(), steam_country(&l))
}

#[test]
fn posix_tags_map_to_steam_codes() {
    assert_eq!(lang_cc("zh_CN.UTF-8"), ("schinese".into(), "CN".into()));
    assert_eq!(lang_cc("ja_JP.UTF-8"), ("japanese".into(), "JP".into()));
    assert_eq!(lang_cc("es_MX.UTF-8"), ("latam".into(), "MX".into()));
    assert_eq!(lang_cc("es_ES@euro"), ("spanish".into(), "ES".into()));
    assert_eq!(lang_cc("pt_BR"), ("brazilian".into(), "BR".into()));
    assert_eq!(lang_cc("nb_NO.UTF-8"), ("norwegian".into(), "NO".into()));
    assert_eq!(lang_cc("en_GB.UTF-8"), ("english".into(), "GB".into()));
}

#[test]
fn bcp47_script_selects_traditional_chinese() {
    assert_eq!(lang_cc("zh-Hant-TW"), ("tchinese".into(), "TW".into()));
    assert_eq!(lang_cc("zh-Hant"), ("tchinese".into(), "TW".into()));
    assert_eq!(lang_cc("zh_HK"), ("tchinese".into(), "HK".into()));
    assert_eq!(lang_cc("zh"), ("schinese".into(), "CN".into()));
}

#[test]
fn language_only_falls_back_to_a_default_country() {
    assert_eq!(lang_cc("de"), ("german".into(), "DE".into()));
    assert_eq!(lang_cc("en"), ("english".into(), "US".into()));
    assert_eq!(lang_cc("xx_YY"), ("english".into(), "YY".into()));
}

#[test]
fn neutral_and_garbage_locales_do_not_parse() {
    for raw in ["C", "POSIX", "C.UTF-8", "", "   ", "1234"] {
        assert!(parse_locale(raw).is_none(), "{raw:?} should not parse");
    }
}

#[test]
fn country_normalization() {
    assert_eq!(normalize_country("de").as_deref(), Some("DE"));
    assert_eq!(normalize_country(" uk ").as_deref(), Some("GB"));
    assert_eq!(normalize_country("usa"), None);
    assert_eq!(normalize_country("u1"), None);
}

#[test]
fn registry_language_reads_hkcu_steam() {
    let raw = "\"Registry\"\n{\n\t\"HKLM\"\n\t{\n\t}\n\t\"HKCU\"\n\t{\n\t\t\"Software\"\n\t\t{\n\
        \t\t\t\"Valve\"\n\t\t\t{\n\t\t\t\t\"Steam\"\n\t\t\t\t{\n\
        \t\t\t\t\t\"steamglobal\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"language\"\t\t\"french\"\n\t\t\t\t\t}\n\
        \t\t\t\t\t\"language\"\t\t\"German\"\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n}\n";
    assert_eq!(registry_steam_language(raw).as_deref(), Some("german"));
    assert_eq!(registry_steam_language("\"Registry\"\n{\n}\n"), None);
}

#[test]
fn install_language_follows_steam_order() {
    assert_eq!(
        pick_install_language(Some("german"), Some("english"), Some("french")),
        "german"
    );
    assert_eq!(
        pick_install_language(None, Some("english"), Some("french")),
        "english"
    );
    assert_eq!(
        pick_install_language(Some(" "), None, Some("French")),
        "french"
    );
    assert_eq!(pick_install_language(None, None, None), "english");
}

#[cfg(windows)]
#[test]
fn windows_steam_language_uses_nonempty_normalized_strings() {
    use crate::core::steam_registry::wide;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyW, RegSetKeyValueW,
    };
    struct TestKey(Vec<u16>);
    impl Drop for TestKey {
        fn drop(&mut self) {
            // SAFETY: Only delete the unique test subkey, even if an assertion fails.
            unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, self.0.as_ptr()) };
        }
    }

    let path = format!(r"Software\AureliaTest-{:032x}", rand::random::<u128>());

    let key = TestKey(wide(&path));
    assert_eq!(language_at(&path), None);
    for (raw, expected) in [(" Spanish ", Some("spanish")), ("   ", None)] {
        let value = wide(raw);
        // SAFETY: NUL-terminated strings and a live UTF-16 buffer sized in bytes.
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.0.as_ptr(),
                wide("Language").as_ptr(),
                REG_SZ,
                value.as_ptr().cast(),
                size_of_val(value.as_slice()) as u32,
            )
        };
        assert_eq!(status, ERROR_SUCCESS);
        let language = language_at(&path);
        assert_eq!(language.as_deref(), expected);
        assert_eq!(
            crate::core::locale::pick_install_language(None, language.as_deref(), Some("french")),
            expected.unwrap_or("french")
        );
    }
}
