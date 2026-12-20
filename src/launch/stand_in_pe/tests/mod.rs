use super::*;

/// Minimal PE with one section.
pub(crate) fn pe_fixture(machine: u16, dll: bool, exports: &[&str]) -> Vec<u8> {
    let wide = machine == 0x8664;
    let lfanew = 0x40usize;
    let opt_size: usize = if wide { 240 } else { 224 };
    let coff = lfanew + 4;
    let opt = coff + 20;
    let sections = opt + opt_size;
    let raw = 0x200usize;
    let va = 0x1000u32;
    // Export dir, names table, strings.
    let mut data = vec![0u8; 40];
    let names_at = data.len();
    data.extend(vec![0u8; exports.len() * 4]);
    let mut name_rvas = Vec::new();
    for name in exports {
        name_rvas.push(va + data.len() as u32);
        data.extend_from_slice(name.as_bytes());
        data.push(0);
    }
    for (i, rva) in name_rvas.iter().enumerate() {
        data[names_at + i * 4..names_at + i * 4 + 4].copy_from_slice(&rva.to_le_bytes());
    }
    data[24..28].copy_from_slice(&(exports.len() as u32).to_le_bytes());
    data[32..36].copy_from_slice(&(va + names_at as u32).to_le_bytes());

    let mut out = vec![0u8; raw];
    out[..2].copy_from_slice(b"MZ");
    out[0x3C..0x40].copy_from_slice(&(lfanew as u32).to_le_bytes());
    out[lfanew..lfanew + 4].copy_from_slice(b"PE\0\0");
    out[coff..coff + 2].copy_from_slice(&machine.to_le_bytes());
    out[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes());
    out[coff + 16..coff + 18].copy_from_slice(&(opt_size as u16).to_le_bytes());
    let flags: u16 = if dll { 0x2002 } else { 0x0002 };
    out[coff + 18..coff + 20].copy_from_slice(&flags.to_le_bytes());
    let magic: u16 = if wide { 0x20B } else { 0x10B };
    out[opt..opt + 2].copy_from_slice(&magic.to_le_bytes());
    let dirs = opt + if wide { 112 } else { 96 };
    if !exports.is_empty() {
        out[dirs..dirs + 4].copy_from_slice(&va.to_le_bytes());
    }
    let sec = sections;
    out[sec..sec + 5].copy_from_slice(b".edat");
    out[sec + 8..sec + 12].copy_from_slice(&(data.len() as u32).to_le_bytes());
    out[sec + 12..sec + 16].copy_from_slice(&va.to_le_bytes());
    out[sec + 16..sec + 20].copy_from_slice(&(data.len() as u32).to_le_bytes());
    out[sec + 20..sec + 24].copy_from_slice(&(raw as u32).to_le_bytes());
    out.extend(data);
    out
}

#[test]
fn reads_machine_and_kind() {
    let dll64 = pe_fixture(0x8664, true, &["CreateInterface"]);
    assert_eq!(
        pe_info(&dll64).unwrap(),
        PeInfo {
            arch: PeArch::X86_64,
            kind: PeKind::Dll
        }
    );
    let exe32 = pe_fixture(0x014C, false, &[]);
    assert_eq!(
        pe_info(&exe32).unwrap(),
        PeInfo {
            arch: PeArch::I386,
            kind: PeKind::Exe
        }
    );
}

#[test]
fn rejects_other_machines_and_garbage() {
    assert!(pe_info(&pe_fixture(0xAA64, true, &[])).is_err());
    assert!(pe_info(b"\x7fELF").is_err());
    assert!(pe_info(b"MZ").is_err());
    let mut no_sig = pe_fixture(0x8664, true, &[]);
    no_sig[0x40] = b'X';
    assert!(pe_info(&no_sig).is_err());
}

#[test]
fn finds_exports_both_widths() {
    for machine in [0x8664, 0x014C] {
        let bytes = pe_fixture(
            machine,
            true,
            &["Breakpad_SteamSetAppID", "CreateInterface"],
        );
        assert!(pe_exports_symbol(&bytes, "CreateInterface").unwrap());
        assert!(!pe_exports_symbol(&bytes, "CreateInterfaceX").unwrap());
    }
}

#[test]
fn no_export_table_is_false() {
    let bytes = pe_fixture(0x8664, true, &[]);
    assert!(!pe_exports_symbol(&bytes, "CreateInterface").unwrap());
}

#[test]
fn install_names_per_arch() {
    assert_eq!(PeArch::X86_64.install_dir(), "win64");
    assert_eq!(PeArch::X86_64.dll_name(), "steamclient64.dll");
    assert_eq!(PeArch::I386.install_dir(), "win32");
    assert_eq!(PeArch::I386.dll_name(), "steamclient.dll");
}

#[test]
fn inspect_accepts_dll_and_named_helper() {
    let dir = tempfile::tempdir().unwrap();
    let dll = dir.path().join("steamclient.dll");
    std::fs::write(&dll, pe_fixture(0x014C, true, &["CreateInterface"])).unwrap();
    assert_eq!(inspect_pe(&dll).unwrap().arch, PeArch::I386);

    let host = dir.path().join(HOST_EXE);
    std::fs::write(&host, pe_fixture(0x8664, false, &[])).unwrap();
    assert_eq!(inspect_pe(&host).unwrap().kind, PeKind::Exe);
}

#[test]
fn inspect_rejects_foreign_pe_files() {
    let dir = tempfile::tempdir().unwrap();
    let other = dir.path().join("game.exe");
    std::fs::write(&other, pe_fixture(0x8664, false, &[])).unwrap();
    assert!(inspect_pe(&other).is_err());

    let host32 = dir.path().join(HOST_EXE);
    std::fs::write(&host32, pe_fixture(0x014C, false, &[])).unwrap();
    assert!(inspect_pe(&host32).is_err());

    let plain = dir.path().join("plain.dll");
    std::fs::write(&plain, pe_fixture(0x8664, true, &["Other"])).unwrap();
    let err = format!("{:#}", inspect_pe(&plain).unwrap_err());
    assert!(err.contains("does not export CreateInterface"), "{err}");
}
