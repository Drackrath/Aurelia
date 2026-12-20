//! Turns a folder into an uploadable depot.
//!
//! Encrypted chunks plus a signed manifest.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{Block, BlockCipherEncrypt, BlockModeEncrypt, KeyInit, KeyIvInit};
use aes::{Aes256, Aes256Enc};
use anyhow::{Context, Result, bail};
use base64::Engine;
use protobuf::Message;
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::{Pkcs1v15Sign, PrivateKey};
use sha1::{Digest, Sha1};
use steam_vent_proto::content_manifest::content_manifest_payload::FileMapping;
use steam_vent_proto::content_manifest::content_manifest_payload::file_mapping::ChunkData;
use steam_vent_proto::content_manifest::{
    ContentManifestMetadata, ContentManifestPayload, ContentManifestSignature,
};

/// Section marks of a manifest.
mod magic {
    pub const PAYLOAD: u32 = 0x71F6_17D0;
    pub const METADATA: u32 = 0x1F48_12BE;
    pub const SIGNATURE: u32 = 0x1B81_B817;
    pub const END: u32 = 0x32C4_15AB;
}

/// `EDepotFileFlag` values.
mod file_flag {
    pub const EXECUTABLE: u32 = 32;
    pub const DIRECTORY: u32 = 64;
}

const DEFAULT_CHUNK: usize = 1 << 20;
const MAX_CHUNK: usize = 16 << 20;
/// Encoded names wrap like OpenSSL's.
const NAME_LINE: usize = 64;
const ZSTD_LEVEL: i32 = 9;

type Sha = [u8; 20];

/// What Steam hands out per build.
pub struct BuildKeys {
    pub aes: [u8; 32],
    /// Private key, DER; may be empty.
    pub signing: Vec<u8>,
}

/// Place of a chunk in the spool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredChunk {
    at: u64,
    pub len: u32,
    /// CRC-32 of the encrypted bytes.
    pub crc: u32,
}

/// Finished build, ready to send.
pub struct BuiltDepot {
    /// Zipped manifest.
    pub manifest: Vec<u8>,
    pub chunks: HashMap<Sha, StoredChunk>,
    /// Encrypted chunks, deleted with us.
    spool: File,
}

impl BuiltDepot {
    /// Encrypted bytes of one chunk.
    pub fn read(&mut self, chunk: StoredChunk) -> Result<Vec<u8>> {
        let mut out = vec![0; chunk.len as usize];
        self.spool.seek(SeekFrom::Start(chunk.at))?;
        self.spool
            .read_exact(&mut out)
            .context("reading a built chunk failed")?;
        Ok(out)
    }
}

/// CBC with the IV up front.
fn encrypt(data: &[u8], key: &[u8; 32]) -> Vec<u8> {
    let iv: [u8; 16] = rand::random();
    let mut head = Block::<Aes256Enc>::from(iv);
    Aes256Enc::new(key.into()).encrypt_block(&mut head);
    let body =
        cbc::Encryptor::<Aes256>::new(key.into(), &iv.into()).encrypt_padded_vec::<Pkcs7>(data);
    [&head[..], &body].concat()
}

/// Adler-32, but starting from zero.
fn chunk_checksum(data: &[u8]) -> u32 {
    const MODULUS: u32 = 65_521;
    let (mut a, mut b) = (0u32, 0u32);
    // Most bytes before overflow.
    for part in data.chunks(5552) {
        for byte in part {
            a += u32::from(*byte);
            b += a;
        }
        a %= MODULUS;
        b %= MODULUS;
    }
    b << 16 | a
}

/// Steam's Zstandard container.
fn compress(data: &[u8]) -> Result<Vec<u8>> {
    let frame = zstd::bulk::compress(data, ZSTD_LEVEL).context("compressing a chunk failed")?;
    let crc = crc32fast::hash(data).to_le_bytes();
    let size = (data.len() as u64).to_le_bytes();
    Ok([b"VSZa", &crc[..], &frame, &crc, &size, b"zsv"].concat())
}

/// Encrypted name, base64 in lines.
fn encrypted_name(name: &str, key: &[u8; 32]) -> String {
    let plain = [name.as_bytes(), &[0]].concat();
    let code = base64::engine::general_purpose::STANDARD.encode(encrypt(&plain, key));
    let mut out = String::with_capacity(code.len() + code.len() / NAME_LINE + 1);
    for (at, c) in code.chars().enumerate() {
        if at > 0 && at % NAME_LINE == 0 {
            out.push('\n');
        }
        out.push(c);
    }
    out.push('\n');
    out
}

struct Entry {
    path: PathBuf,
    /// Backslashes between parts.
    name: String,
    directory: bool,
    executable: bool,
}

#[cfg(unix)]
fn executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Files and folders below `root`.
///
/// Links are left out, never followed.
fn entries(root: &Path) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    let walk = walkdir::WalkDir::new(root).min_depth(1).sort_by_file_name();
    for entry in walk {
        let entry = entry.with_context(|| format!("reading {} failed", root.display()))?;
        let kind = entry.file_type();
        if !kind.is_file() && !kind.is_dir() {
            tracing::warn!("not uploading {}: not a file", entry.path().display());
            continue;
        }
        let mut parts = Vec::new();
        for part in entry.path().strip_prefix(root)?.components() {
            match part.as_os_str().to_str() {
                Some(part) if !part.contains('\\') => parts.push(part),
                _ => bail!("{} has an unusable name", entry.path().display()),
            }
        }
        let name = parts.join("\\");
        let meta = std::fs::symlink_metadata(entry.path())?;
        out.push(Entry {
            name,
            directory: kind.is_dir(),
            executable: kind.is_file() && executable(&meta),
            path: entry.into_path(),
        });
    }
    Ok(out)
}

/// Fills `buf`; shorter only at the end.
fn read_full(file: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

struct Builder<'a> {
    key: &'a [u8; 32],
    chunk_size: usize,
    spool: File,
    at: u64,
    chunks: HashMap<Sha, StoredChunk>,
    original: u64,
    compressed: u64,
}

impl Builder<'_> {
    fn store(&mut self, plain: &[u8], sha: Sha) -> Result<StoredChunk> {
        if let Some(known) = self.chunks.get(&sha) {
            return Ok(*known);
        }
        let wire = encrypt(&compress(plain)?, self.key);
        self.spool
            .write_all(&wire)
            .context("storing a built chunk failed")?;
        let stored = StoredChunk {
            at: self.at,
            len: u32::try_from(wire.len())?,
            crc: crc32fast::hash(&wire),
        };
        self.at += wire.len() as u64;
        self.chunks.insert(sha, stored);
        Ok(stored)
    }

    fn add_content(&mut self, path: &Path, mapping: &mut FileMapping) -> Result<()> {
        let mut file =
            File::open(path).with_context(|| format!("opening {} failed", path.display()))?;
        let mut whole = Sha1::new();
        let mut offset = 0u64;
        let mut buf = vec![0; self.chunk_size];
        loop {
            let n = read_full(&mut file, &mut buf)
                .with_context(|| format!("reading {} failed", path.display()))?;
            if n == 0 {
                break;
            }
            let plain = &buf[..n];
            whole.update(plain);
            let sha: Sha = Sha1::digest(plain).into();
            let stored = self.store(plain, sha)?;
            let mut chunk = ChunkData::new();
            chunk.set_sha(sha.to_vec());
            chunk.set_crc(chunk_checksum(plain));
            chunk.set_offset(offset);
            chunk.set_cb_original(u32::try_from(n)?);
            chunk.set_cb_compressed(stored.len);
            mapping.chunks.push(chunk);
            offset += n as u64;
            self.compressed += u64::from(stored.len);
        }
        self.original += offset;
        mapping.set_size(offset);
        mapping.set_sha_content(whole.finalize().to_vec());
        Ok(())
    }
}

/// Magic, length and body.
fn section(mark: u32, body: &[u8]) -> Result<Vec<u8>> {
    let len = u32::try_from(body.len()).context("the manifest is too large")?;
    Ok([&mark.to_le_bytes()[..], &len.to_le_bytes(), body].concat())
}

/// Signature over the first two sections.
fn signature(signed: &[u8], key: &[u8]) -> Result<Vec<u8>> {
    let mut msg = ContentManifestSignature::new();
    if !key.is_empty() {
        let key = PrivateKey::from_pkcs8_der(key)
            .or_else(|_| PrivateKey::from_pkcs1_der(key))
            .context("Steam sent an unusable signing key")?;
        let made = key
            .sign(Pkcs1v15Sign::new::<Sha1>(), &Sha1::digest(signed))
            .context("signing the manifest failed")?;
        msg.set_signature(made);
    }
    Ok(msg.write_to_bytes()?)
}

/// Single-entry zip like Steam's own.
///
/// Other writers' dates are refused.
fn zip_manifest(plain: &[u8]) -> Result<Vec<u8>> {
    let mut deflate =
        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    deflate.write_all(plain)?;
    let data = deflate.finish()?;
    // Version 2.0, no flags, deflate, 1980-01-01.
    let mut common: Vec<u8> = [20u16, 0, 8, 0, 0x21]
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect();
    let sizes = [
        crc32fast::hash(plain),
        u32::try_from(data.len())?,
        u32::try_from(plain.len())?,
    ];
    common.extend(sizes.into_iter().flat_map(u32::to_le_bytes));
    // Name length, no extra field.
    common.extend_from_slice(&[1, 0, 0, 0]);
    let mut out = [&b"PK\x03\x04"[..], &common, b"z", &data].concat();
    let directory_at = u32::try_from(out.len())?;
    // Comment, disk, attributes, offset: zero.
    let directory = [&b"PK\x01\x02\x14\x00"[..], &common, &[0; 14], b"z"].concat();
    out.extend_from_slice(&directory);
    out.extend_from_slice(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
    out.extend_from_slice(&u32::try_from(directory.len())?.to_le_bytes());
    out.extend_from_slice(&directory_at.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    Ok(out)
}

fn plain_manifest(
    payload: &ContentManifestPayload,
    metadata: &mut ContentManifestMetadata,
    key: &[u8],
) -> Result<Vec<u8>> {
    let payload = payload.write_to_bytes()?;
    let mut crc = crc32fast::Hasher::new();
    crc.update(&u32::try_from(payload.len())?.to_le_bytes());
    crc.update(&payload);
    metadata.set_crc_encrypted(crc.finalize());
    let mut out = section(magic::PAYLOAD, &payload)?;
    out.extend(section(magic::METADATA, &metadata.write_to_bytes()?)?);
    let signature = signature(&out, key)?;
    out.extend(section(magic::SIGNATURE, &signature)?);
    out.extend_from_slice(&magic::END.to_le_bytes());
    Ok(out)
}

/// Builds `dir`; chunks go to `spool_dir`.
pub fn build(
    dir: &Path,
    spool_dir: &Path,
    depot_id: u32,
    keys: &BuildKeys,
    chunk_size: usize,
    now: u32,
) -> Result<BuiltDepot> {
    if !dir.is_dir() {
        bail!("{} is not a folder", dir.display());
    }
    let entries = entries(dir)?;
    if entries.iter().all(|e| e.directory) {
        bail!("{} has no files to upload", dir.display());
    }
    let mut builder = Builder {
        key: &keys.aes,
        chunk_size: match chunk_size {
            0 => DEFAULT_CHUNK,
            n => n.min(MAX_CHUNK),
        },
        spool: tempfile::tempfile_in(spool_dir).context("creating the upload spool failed")?,
        at: 0,
        chunks: HashMap::new(),
        original: 0,
        compressed: 0,
    };
    let mut payload = ContentManifestPayload::new();
    for entry in &entries {
        let mut mapping = FileMapping::new();
        mapping.set_filename(encrypted_name(&entry.name, &keys.aes));
        mapping.set_sha_filename(Sha1::digest(entry.name.to_lowercase()).to_vec());
        if entry.directory {
            mapping.set_flags(file_flag::DIRECTORY);
            mapping.set_size(0);
            mapping.set_sha_content(vec![0; 20]);
        } else {
            mapping.set_flags(if entry.executable {
                file_flag::EXECUTABLE
            } else {
                0
            });
            builder.add_content(&entry.path, &mut mapping)?;
        }
        payload.mappings.push(mapping);
    }
    payload
        .mappings
        .sort_by_cached_key(|m| m.filename().to_ascii_lowercase());
    // Steam wants every field present.
    let mut metadata = ContentManifestMetadata::new();
    metadata.set_depot_id(depot_id);
    metadata.set_gid_manifest(0);
    metadata.set_creation_time(now);
    metadata.set_filenames_encrypted(true);
    metadata.set_cb_disk_original(builder.original);
    metadata.set_cb_disk_compressed(builder.compressed);
    metadata.set_unique_chunks(u32::try_from(builder.chunks.len())?);
    metadata.set_crc_clear(0);
    let manifest = plain_manifest(&payload, &mut metadata, &keys.signing)?;
    Ok(BuiltDepot {
        manifest: zip_manifest(&manifest)?,
        chunks: builder.chunks,
        spool: builder.spool,
    })
}

#[cfg(test)]
mod tests;
