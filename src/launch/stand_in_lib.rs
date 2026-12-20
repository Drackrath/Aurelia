//! Finds and checks stand-in libraries.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use crate::launch::stand_in_pe::{PeArch, PeInfo, PeKind, inspect_pe, is_pe};

/// Export every stand-in has.
pub const ENTRY_SYMBOL: &str = "CreateInterface";
/// Name cargo gives the cdylib.
const CARGO_LIB: &str = "libsteamclient.so";

/// Variables Valve's client gives games.
///
/// Some games use them to tell a Steam launch. Values already set win.
pub fn add_steam_launch_env(env: &mut std::collections::HashMap<String, String>) {
    let game = env.get("SteamGameId").or_else(|| env.get("SteamAppId"));
    let Some(game) = game.cloned() else { return };
    env.entry("SteamGameId".into())
        .or_insert_with(|| game.clone());
    env.entry("SteamOverlayGameId".into()).or_insert(game);
    for flag in ["SteamClientLaunch", "SteamEnv"] {
        env.entry(flag.into()).or_insert_with(|| "1".into());
    }
}

/// Architecture of an ELF library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElfArch {
    X86_64,
    I386,
}

impl ElfArch {
    /// Layout folder name.
    pub fn sdk_dir(self) -> &'static str {
        match self {
            Self::X86_64 => "sdk64",
            Self::I386 => "sdk32",
        }
    }
}

/// Little-endian field reader.
struct Elf<'a> {
    bytes: &'a [u8],
    wide: bool,
}

impl Elf<'_> {
    fn u16(&self, at: usize) -> Option<u64> {
        let b = self.bytes.get(at..at + 2)?;
        Some(u64::from(u16::from_le_bytes([b[0], b[1]])))
    }

    fn u32(&self, at: usize) -> Option<u64> {
        let b = self.bytes.get(at..at + 4)?;
        Some(u64::from(u32::from_le_bytes(b.try_into().ok()?)))
    }

    fn u64(&self, at: usize) -> Option<u64> {
        let b = self.bytes.get(at..at + 8)?;
        Some(u64::from_le_bytes(b.try_into().ok()?))
    }

    /// Address-sized field.
    fn word(&self, at: usize) -> Option<u64> {
        if self.wide {
            self.u64(at)
        } else {
            self.u32(at)
        }
    }
}

/// Reads class and machine.
pub fn elf_arch(bytes: &[u8]) -> Result<ElfArch> {
    if bytes.get(..4) != Some(b"\x7fELF") {
        bail!("not an ELF file");
    }
    let class = bytes.get(4).copied().unwrap_or(0);
    if bytes.get(5) != Some(&1) {
        bail!("not a little-endian ELF file");
    }
    let machine = Elf { bytes, wide: false }
        .u16(0x12)
        .ok_or_else(|| anyhow!("truncated ELF header"))?;
    match (class, machine) {
        (2, 62) => Ok(ElfArch::X86_64),
        (1, 3) => Ok(ElfArch::I386),
        (1 | 2, m) => bail!("ELF for machine {m}, not x86_64 or i386"),
        (c, _) => bail!("unknown ELF class {c}"),
    }
}

/// `name` is a defined dynamic symbol.
pub fn exports_symbol(bytes: &[u8], name: &str) -> Result<bool> {
    let arch = elf_arch(bytes)?;
    let elf = Elf {
        bytes,
        wide: arch == ElfArch::X86_64,
    };
    let bad = || anyhow!("truncated or malformed ELF section table");
    let (shoff, shentsize, shnum) = if elf.wide {
        (elf.u64(0x28), elf.u16(0x3A), elf.u16(0x3C))
    } else {
        (elf.u32(0x20), elf.u16(0x2E), elf.u16(0x30))
    };
    let (shoff, shentsize, shnum) = (
        shoff.ok_or_else(bad)?,
        shentsize.ok_or_else(bad)?,
        shnum.ok_or_else(bad)?,
    );
    let section = |i: u64| -> Option<usize> { usize::try_from(shoff + i * shentsize).ok() };
    // Field offsets per class.
    let (off_at, size_at, link_at, entsize_at) = if elf.wide {
        (0x18, 0x20, 0x28, 0x38)
    } else {
        (0x10, 0x14, 0x18, 0x24)
    };
    let mut found_table = false;
    for i in 0..shnum {
        let at = section(i).ok_or_else(bad)?;
        // SHT_DYNSYM is 11.
        if elf.u32(at + 4).ok_or_else(bad)? != 11 {
            continue;
        }
        found_table = true;
        let sym_off = elf.word(at + off_at).ok_or_else(bad)?;
        let sym_size = elf.word(at + size_at).ok_or_else(bad)?;
        let link = elf.u32(at + link_at).ok_or_else(bad)?;
        let entsize = elf.word(at + entsize_at).ok_or_else(bad)?.max(1);
        let str_at = section(link).ok_or_else(bad)?;
        let str_off = elf.word(str_at + off_at).ok_or_else(bad)?;
        let str_size = elf.word(str_at + size_at).ok_or_else(bad)?;
        let strings = usize::try_from(str_off)
            .ok()
            .and_then(|o| bytes.get(o..o + usize::try_from(str_size).ok()?))
            .ok_or_else(bad)?;
        for n in 0..sym_size / entsize {
            let sym = usize::try_from(sym_off + n * entsize).map_err(|_| bad())?;
            let name_at = usize::try_from(elf.u32(sym).ok_or_else(bad)?).map_err(|_| bad())?;
            let shndx_at = if elf.wide { sym + 6 } else { sym + 14 };
            let defined = elf.u16(shndx_at).ok_or_else(bad)? != 0;
            let sym_name = strings
                .get(name_at..)
                .and_then(|s| s.split(|b| *b == 0).next())
                .unwrap_or_default();
            if defined && sym_name == name.as_bytes() {
                return Ok(true);
            }
        }
    }
    if !found_table {
        bail!("no dynamic symbol table");
    }
    Ok(false)
}

/// Checks one library; returns its arch.
pub fn inspect_library(path: &Path) -> Result<ElfArch> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let arch =
        elf_arch(&bytes).with_context(|| format!("{} is not a usable library", path.display()))?;
    let exported = exports_symbol(&bytes, ENTRY_SYMBOL)
        .with_context(|| format!("{} has no readable symbol table", path.display()))?;
    if !exported {
        bail!(
            "{} does not export {ENTRY_SYMBOL}; it is not a stand-in steamclient.so",
            path.display()
        );
    }
    Ok(arch)
}

/// Libraries found for each arch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolved {
    pub sdk64: Option<PathBuf>,
    pub sdk32: Option<PathBuf>,
    /// `steamclient64.dll` for Wine.
    pub win64: Option<PathBuf>,
    /// `steamclient.dll` for Wine.
    pub win32: Option<PathBuf>,
    /// Helper holding `ActiveProcess\pid`.
    pub host: Option<PathBuf>,
}

impl Resolved {
    /// Nothing was found.
    pub fn is_empty(&self) -> bool {
        self.slots().iter().all(|(slot, _)| slot.is_none())
    }

    /// The slot installed at `rel`.
    pub(crate) fn has(&self, rel: &str) -> bool {
        self.slots().iter().any(|(f, at)| *at == rel && f.is_some())
    }

    /// Slots with their install paths.
    fn slots(&self) -> [(&Option<PathBuf>, &'static str); 5] {
        [
            (&self.sdk64, "sdk64/steamclient.so"),
            (&self.sdk32, "sdk32/steamclient.so"),
            (&self.win64, "win64/steamclient64.dll"),
            (&self.win32, "win32/steamclient.dll"),
            (&self.host, HOST_INSTALL),
        ]
    }

    fn slots_mut(&mut self) -> [&mut Option<PathBuf>; 5] {
        [
            &mut self.sdk64,
            &mut self.sdk32,
            &mut self.win64,
            &mut self.win32,
            &mut self.host,
        ]
    }

    fn slot_mut(&mut self, kind: Found) -> &mut Option<PathBuf> {
        match kind {
            Found::Elf(ElfArch::X86_64) => &mut self.sdk64,
            Found::Elf(ElfArch::I386) => &mut self.sdk32,
            Found::Pe(PeInfo {
                kind: PeKind::Exe, ..
            }) => &mut self.host,
            Found::Pe(PeInfo {
                arch: PeArch::X86_64,
                ..
            }) => &mut self.win64,
            Found::Pe(PeInfo {
                arch: PeArch::I386, ..
            }) => &mut self.win32,
        }
    }
}

/// Helper path inside the install dir.
pub const HOST_INSTALL: &str = "win64/aureliaworks-host.exe";

/// What one candidate file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    Elf(ElfArch),
    Pe(PeInfo),
}

/// Checks an ELF or PE candidate.
fn inspect_any(path: &Path) -> Result<Found> {
    let mut magic = [0u8; 2];
    let head = std::fs::File::open(path)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic))
        .with_context(|| format!("cannot read {}", path.display()));
    if head.is_ok() && is_pe(&magic) {
        return inspect_pe(path).map(Found::Pe);
    }
    inspect_library(path).map(Found::Elf)
}

/// Expands `~`, absolute against `cwd`.
pub fn absolute(input: &str, cwd: &Path, home: &Path) -> PathBuf {
    let input = input.trim();
    let path = match input.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            home.join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(input),
    };
    if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    }
}

/// Name cargo gives the Windows cdylib.
const CARGO_DLL: &str = "steamclient.dll";

/// Library candidates inside a folder.
fn candidates(dir: &Path) -> Vec<PathBuf> {
    let i686 = "i686-unknown-linux-gnu/release";
    let x64 = "x86_64-unknown-linux-gnu/release";
    let win64 = "x86_64-pc-windows-gnu/release";
    let win32 = "i686-pc-windows-gnu/release";
    let mut out = vec![
        // Installed layout.
        dir.join("sdk64/steamclient.so"),
        dir.join("sdk32/steamclient.so"),
        dir.join("win64/steamclient64.dll"),
        dir.join("win32/steamclient.dll"),
        dir.join(HOST_INSTALL),
    ];
    // Checkout, then target dir.
    for base in [dir.join("target"), dir.to_path_buf()] {
        out.push(base.join("release").join(CARGO_LIB));
        out.push(base.join(x64).join(CARGO_LIB));
        out.push(base.join(i686).join(CARGO_LIB));
        out.push(base.join(win64).join(CARGO_DLL));
        out.push(base.join(win64).join(crate::launch::stand_in_pe::HOST_EXE));
        out.push(base.join(win32).join(CARGO_DLL));
    }
    out
}

/// File or folder to checked libraries.
pub fn resolve(input: &str, cwd: &Path, home: &Path) -> Result<Resolved> {
    if input.trim().is_empty() {
        bail!("empty stand-in path");
    }
    let path = absolute(input, cwd, home);
    let path = path
        .canonicalize()
        .with_context(|| format!("{} does not exist", path.display()))?;
    let mut out = Resolved::default();
    let mut put = |file: PathBuf, kind: Found| {
        let slot = out.slot_mut(kind);
        // First match per slot wins.
        if slot.is_none() {
            *slot = Some(file);
        }
    };
    if path.is_file() {
        let kind = inspect_any(&path)?;
        put(path, kind);
        return Ok(out);
    }
    let mut problems = Vec::new();
    for file in candidates(&path).into_iter().filter(|f| f.is_file()) {
        let file = file.canonicalize().unwrap_or(file);
        match inspect_any(&file) {
            Ok(kind) => put(file, kind),
            Err(e) => problems.push(format!("{e:#}")),
        }
    }
    if out.is_empty() {
        let tried: Vec<String> = candidates(&path)
            .iter()
            .map(|c| c.display().to_string())
            .collect();
        let mut msg = format!(
            "no stand-in steamclient.so or steamclient DLL found in {}; looked for {}",
            path.display(),
            tried.join(", ")
        );
        if !problems.is_empty() {
            msg.push_str(&format!(" ({})", problems.join("; ")));
        }
        bail!(msg);
    }
    Ok(out)
}

/// Installed name inside `sdk64`/`sdk32`.
pub const INSTALLED_NAME: &str = "steamclient.so";

/// Atomic copies into `dir`, mode 0644.
pub fn install(resolved: &Resolved, dir: &Path) -> Result<Resolved> {
    let mut out = resolved.clone();
    let rels = resolved.slots().map(|(_, rel)| rel);
    for (slot, rel) in out.slots_mut().into_iter().zip(rels) {
        let Some(src) = slot.take() else { continue };
        let dest = dir.join(rel);
        copy_atomic(&src, &dest)?;
        write_hash(&dest)?;
        *slot = Some(dest);
    }
    Ok(out)
}

/// Copy to temp, then rename.
pub fn copy_atomic(src: &Path, dest: &Path) -> Result<()> {
    let parent = dest.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)
        .with_context(|| format!("cannot create {}", parent.display()))?;
    if dest.canonicalize().ok() == src.canonicalize().ok() {
        return Ok(());
    }
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    let tmp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let copied = std::fs::copy(src, &tmp)
        .with_context(|| format!("cannot copy {} to {}", src.display(), tmp.display()))
        .and_then(|_| set_mode(&tmp))
        .and_then(|()| {
            std::fs::rename(&tmp, dest)
                .with_context(|| format!("cannot install {}", dest.display()))
        });
    if copied.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    copied
}

/// Sidecar holding the expected hash.
pub fn hash_file(lib: &Path) -> PathBuf {
    let mut name = lib.as_os_str().to_owned();
    name.push(".sha256");
    PathBuf::from(name)
}

/// Lowercase hex SHA-256 of a file.
pub fn sha256_hex(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut file =
        std::fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut file, &mut buf)
            .with_context(|| format!("cannot read {}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Records the hash next to `lib`.
fn write_hash(lib: &Path) -> Result<()> {
    let hash = sha256_hex(lib)?;
    let sidecar = hash_file(lib);
    let tmp = sidecar.with_extension(format!("sha256.{}.tmp", std::process::id()));
    std::fs::write(&tmp, format!("{hash}\n"))
        .and_then(|()| std::fs::rename(&tmp, &sidecar))
        .with_context(|| format!("cannot write {}", sidecar.display()))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

/// Recorded hash matches the file.
pub fn verify(lib: &Path) -> Result<()> {
    if !lib.is_file() {
        bail!(
            "stand-in library {} is missing; reinstall it with \
             `aurelia config aureliaworks --install` (or `--path <libsteamclient.so>`)",
            lib.display()
        );
    }
    let sidecar = hash_file(lib);
    let expected = std::fs::read_to_string(&sidecar).map_err(|_| {
        anyhow!(
            "no recorded hash for the stand-in library {} ({} missing); reinstall it with \
             `aurelia config aureliaworks --install` (or `--path <libsteamclient.so>`)",
            lib.display(),
            sidecar.display()
        )
    })?;
    let expected = expected.trim().to_ascii_lowercase();
    let actual = sha256_hex(lib)?;
    if expected != actual {
        bail!(
            "refusing to launch: the stand-in library {} changed since it was installed \
             (expected SHA-256 {expected}, found {actual}); if you rebuilt it, reinstall with \
             `aurelia config aureliaworks --path <libsteamclient.so>`",
            lib.display()
        );
    }
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644))
        .with_context(|| format!("cannot set mode of {}", path.display()))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path) -> Result<()> {
    Ok(())
}

/// Install folder name.
pub const CLIENT_DIR: &str = "aureliaworks";
/// Pre-rename folder name.
pub const OLD_CLIENT_DIR: &str = "steamworks";

/// Moves `base/steamworks` to `base/aureliaworks`.
///
/// Hash sidecars move along, unchanged.
pub fn migrate_client_dir(base: &Path) -> PathBuf {
    let new = base.join(CLIENT_DIR);
    let old = base.join(OLD_CLIENT_DIR);
    if !new.exists() && old.is_dir() {
        match std::fs::rename(&old, &new) {
            Ok(()) => tracing::info!(
                "moved the stand-in library from {} to {}",
                old.display(),
                new.display()
            ),
            Err(e) => {
                tracing::warn!("could not move {} to {}: {e}", old.display(), new.display());
                // Keep using the old folder.
                return old;
            }
        }
    }
    new
}

/// Default stand-in install directory.
pub fn default_client_dir() -> Option<PathBuf> {
    crate::core::config::data_dir()
        .ok()
        .map(|d| migrate_client_dir(&d))
}

/// Configured folder, old default remapped.
pub fn configured_client_dir(config: &crate::core::config::LauncherConfig) -> Option<PathBuf> {
    let Some(custom) = config.aureliaworks_path.as_deref().map(PathBuf::from) else {
        return default_client_dir();
    };
    let base = crate::core::config::data_dir().ok();
    Some(match base {
        Some(base) => remap_old_dir(&custom, &base),
        None => custom,
    })
}

/// Old default path, remapped.
pub fn remap_old_dir(path: &Path, base: &Path) -> PathBuf {
    match path.strip_prefix(base.join(OLD_CLIENT_DIR)) {
        Ok(rest) => migrate_client_dir(base).join(rest),
        Err(_) => path.to_path_buf(),
    }
}

#[cfg(test)]
pub(crate) mod tests;
