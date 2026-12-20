use super::*;
use aes::Aes256Dec;
use aes::cipher::{BlockCipherDecrypt, BlockModeDecrypt};
use rsa::pkcs8::EncodePrivateKey;

const KEY: [u8; 32] = [7; 32];

fn decrypt(wire: &[u8]) -> Vec<u8> {
    let mut iv = Block::<Aes256Dec>::try_from(&wire[..16]).unwrap();
    Aes256Dec::new(&KEY.into()).decrypt_block(&mut iv);
    let mut body = wire[16..].to_vec();
    cbc::Decryptor::<Aes256>::new(&KEY.into(), &iv)
        .decrypt_padded::<Pkcs7>(&mut body)
        .unwrap()
        .to_vec()
}

fn unpack(wire: &[u8]) -> Vec<u8> {
    let vsz = decrypt(wire);
    let n = vsz.len();
    assert_eq!((&vsz[..4], &vsz[n - 3..]), (&b"VSZa"[..], &b"zsv"[..]));
    let size = u64::from_le_bytes(vsz[n - 11..n - 3].try_into().unwrap());
    let plain = zstd::bulk::decompress(&vsz[8..n - 15], size as usize).unwrap();
    assert_eq!(vsz[4..8], crc32fast::hash(&plain).to_le_bytes());
    assert_eq!(vsz[n - 15..n - 11], vsz[4..8]);
    plain
}

fn name(mapping: &FileMapping) -> String {
    let code: String = mapping.filename().split('\n').collect();
    let wire = base64::engine::general_purpose::STANDARD
        .decode(code)
        .unwrap();
    let plain = String::from_utf8(decrypt(&wire)).unwrap();
    plain.strip_suffix('\0').expect("ends with zero").to_owned()
}

/// Sections of an unzipped manifest.
fn sections(zipped: &[u8]) -> (Vec<u8>, Vec<(u32, Vec<u8>)>) {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zipped)).unwrap();
    let mut raw = Vec::new();
    let mut entry = zip.by_name("z").unwrap();
    entry.read_to_end(&mut raw).unwrap();
    let mut out = Vec::new();
    let mut at = 0;
    loop {
        let mark = u32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
        if mark == magic::END {
            assert_eq!(at + 4, raw.len());
            return (raw, out);
        }
        let len = u32::from_le_bytes(raw[at + 4..at + 8].try_into().unwrap()) as usize;
        out.push((mark, raw[at + 8..at + 8 + len].to_vec()));
        at += 8 + len;
    }
}

fn folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("Maps")).unwrap();
    std::fs::write(dir.path().join("Maps/a.bin"), vec![5u8; 2500]).unwrap();
    std::fs::write(dir.path().join("readme.txt"), b"hello").unwrap();
    std::fs::write(dir.path().join("copy.txt"), b"hello").unwrap();
    std::fs::write(dir.path().join("empty"), b"").unwrap();
    dir
}

fn run(dir: &Path, signing: Vec<u8>) -> Result<BuiltDepot> {
    let keys = BuildKeys { aes: KEY, signing };
    let spool = tempfile::tempdir().unwrap();
    build(dir, spool.path(), 480, &keys, 1000, 99)
}

#[test]
fn chunks_restore_the_files() {
    let dir = folder();
    let mut built = run(dir.path(), Vec::new()).unwrap();
    let (_, parts) = sections(&built.manifest);
    let payload = ContentManifestPayload::parse_from_bytes(&parts[0].1).unwrap();
    let mut seen = Vec::new();
    for mapping in &payload.mappings {
        let mut content = Vec::new();
        for chunk in &mapping.chunks {
            let sha: Sha = chunk.sha().try_into().unwrap();
            let stored = built.chunks[&sha];
            assert_eq!(stored.len, chunk.cb_compressed());
            assert_eq!(chunk.offset(), content.len() as u64);
            let wire = built.read(stored).unwrap();
            assert_eq!(crc32fast::hash(&wire), stored.crc);
            let plain = unpack(&wire);
            assert_eq!(Sha1::digest(&plain)[..], sha[..]);
            assert_eq!(chunk.crc(), chunk_checksum(&plain));
            content.extend(plain);
        }
        assert_eq!(mapping.size(), content.len() as u64);
        let name = name(mapping);
        assert_eq!(
            mapping.sha_filename(),
            &Sha1::digest(name.to_lowercase())[..]
        );
        if mapping.flags() & file_flag::DIRECTORY == 0 {
            assert_eq!(mapping.sha_content(), &Sha1::digest(&content)[..]);
        }
        seen.push((name, mapping.flags(), content.len()));
    }
    seen.sort();
    let expected = [
        ("Maps", 64, 0),
        ("Maps\\a.bin", 0, 2500),
        ("copy.txt", 0, 5),
        ("empty", 0, 0),
        ("readme.txt", 0, 5),
    ];
    assert_eq!(seen, expected.map(|(n, f, l)| (n.to_owned(), f, l)));
    // Equal content is stored once.
    assert_eq!(built.chunks.len(), 3);
}

#[test]
fn metadata_is_complete_and_checked() {
    let built = run(folder().path(), Vec::new()).unwrap();
    let (_, parts) = sections(&built.manifest);
    let marks: Vec<u32> = parts.iter().map(|p| p.0).collect();
    assert_eq!(marks, [magic::PAYLOAD, magic::METADATA, magic::SIGNATURE]);
    let meta = ContentManifestMetadata::parse_from_bytes(&parts[1].1).unwrap();
    assert_eq!((meta.depot_id, meta.creation_time), (Some(480), Some(99)));
    assert_eq!((meta.gid_manifest, meta.crc_clear), (Some(0), Some(0)));
    assert_eq!(meta.filenames_encrypted, Some(true));
    assert_eq!(meta.cb_disk_original, Some(2510));
    assert_eq!(meta.unique_chunks, Some(3));
    let payload = &parts[0].1;
    let checked = [&(payload.len() as u32).to_le_bytes()[..], payload].concat();
    assert_eq!(meta.crc_encrypted(), crc32fast::hash(&checked));
    let payload = ContentManifestPayload::parse_from_bytes(payload).unwrap();
    let names: Vec<_> = payload
        .mappings
        .iter()
        .map(|m| m.filename().to_ascii_lowercase())
        .collect();
    assert!(names.is_sorted());
    for name in payload.mappings.iter().map(|m| m.filename()) {
        assert!(name.ends_with('\n'));
        assert!(name.lines().all(|l| l.len() <= NAME_LINE));
    }
}

#[test]
fn signature_covers_both_sections() {
    let mut rng = rsa::rand_core::UnwrapErr(rand::rngs::SysRng);
    let key = PrivateKey::new(&mut rng, 1024).unwrap();
    let der = key.to_pkcs8_der().unwrap().as_bytes().to_vec();
    let built = run(folder().path(), der).unwrap();
    let (raw, parts) = sections(&built.manifest);
    let signed = 16 + parts[0].1.len() + parts[1].1.len();
    let signature = ContentManifestSignature::parse_from_bytes(&parts[2].1).unwrap();
    key.to_public_key()
        .verify(
            Pkcs1v15Sign::new::<Sha1>(),
            &Sha1::digest(&raw[..signed]),
            signature.signature(),
        )
        .unwrap();
    assert!(run(folder().path(), vec![1, 2, 3]).is_err(), "bad key");
}

#[test]
fn zip_has_steams_plain_header() {
    let zipped = zip_manifest(b"manifest").unwrap();
    assert_eq!(&zipped[..14], b"PK\x03\x04\x14\0\0\0\x08\0\0\0\x21\0");
    assert_eq!(&zipped[26..31], b"\x01\0\0\0z");
}

#[test]
fn nothing_to_upload_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    assert!(run(dir.path(), Vec::new()).is_err());
    std::fs::create_dir(dir.path().join("only")).unwrap();
    assert!(run(dir.path(), Vec::new()).is_err());
    assert!(run(&dir.path().join("missing"), Vec::new()).is_err());
}

#[cfg(unix)]
#[test]
fn links_stay_out_and_exec_bits_stay() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("run.sh");
    std::fs::write(&script, b"x").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", dir.path().join("link")).unwrap();
    let built = run(dir.path(), Vec::new()).unwrap();
    let (_, parts) = sections(&built.manifest);
    let payload = ContentManifestPayload::parse_from_bytes(&parts[0].1).unwrap();
    assert_eq!(payload.mappings.len(), 1);
    assert_eq!(payload.mappings[0].flags(), file_flag::EXECUTABLE);
}

#[test]
fn checksum_starts_at_zero() {
    assert_eq!(chunk_checksum(b""), 0);
    assert_eq!(chunk_checksum(b"ab"), (97 + 195) << 16 | 195);
}
