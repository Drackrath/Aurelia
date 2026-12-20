//! Checks Windows stand-in DLLs and helpers.

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};

/// Architecture of a PE file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeArch {
    X86_64,
    I386,
}

impl PeArch {
    /// Install folder for this arch.
    pub fn install_dir(self) -> &'static str {
        match self {
            Self::X86_64 => "win64",
            Self::I386 => "win32",
        }
    }

    /// Name Steam's loader expects.
    pub fn dll_name(self) -> &'static str {
        match self {
            Self::X86_64 => "steamclient64.dll",
            Self::I386 => "steamclient.dll",
        }
    }
}

/// DLL or executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeKind {
    Dll,
    Exe,
}

/// Header facts of one PE file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeInfo {
    pub arch: PeArch,
    pub kind: PeKind,
}

/// Name of the helper executable.
pub const HOST_EXE: &str = "aureliaworks-host.exe";

/// Starts with the `MZ` magic.
pub fn is_pe(bytes: &[u8]) -> bool {
    bytes.get(..2) == Some(b"MZ")
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let b = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(b.try_into().ok()?))
}

/// Offset of the COFF header.
fn coff_at(bytes: &[u8]) -> Result<usize> {
    if !is_pe(bytes) {
        bail!("not a PE file");
    }
    let lfanew = u32_at(bytes, 0x3C).ok_or_else(|| anyhow!("truncated DOS header"))? as usize;
    if bytes.get(lfanew..lfanew.saturating_add(4)) != Some(b"PE\0\0") {
        bail!("no PE signature");
    }
    Ok(lfanew + 4)
}

/// Reads machine and DLL flag.
pub fn pe_info(bytes: &[u8]) -> Result<PeInfo> {
    let coff = coff_at(bytes)?;
    let truncated = || anyhow!("truncated COFF header");
    let machine = u16_at(bytes, coff).ok_or_else(truncated)?;
    let flags = u16_at(bytes, coff + 18).ok_or_else(truncated)?;
    let arch = match machine {
        0x8664 => PeArch::X86_64,
        0x014C => PeArch::I386,
        m => bail!("PE for machine {m:#06x}, not x86_64 or i386"),
    };
    // IMAGE_FILE_DLL.
    let kind = if flags & 0x2000 != 0 {
        PeKind::Dll
    } else {
        PeKind::Exe
    };
    Ok(PeInfo { arch, kind })
}

/// Section-mapped RVA to file offset.
fn rva_offset(bytes: &[u8], sections: usize, count: usize, rva: u32) -> Option<usize> {
    (0..count).find_map(|i| {
        let at = sections + i * 40;
        let size = u32_at(bytes, at + 8)?.max(u32_at(bytes, at + 16)?);
        let va = u32_at(bytes, at + 12)?;
        let raw = u32_at(bytes, at + 20)?;
        (rva >= va && rva < va.checked_add(size)?).then(|| (raw + (rva - va)) as usize)
    })
}

/// `name` is in the export table.
pub fn pe_exports_symbol(bytes: &[u8], name: &str) -> Result<bool> {
    let coff = coff_at(bytes)?;
    let bad = || anyhow!("truncated or malformed PE headers");
    let count = u16_at(bytes, coff + 2).ok_or_else(bad)? as usize;
    let opt_size = u16_at(bytes, coff + 16).ok_or_else(bad)? as usize;
    let opt = coff + 20;
    // Data directories differ per magic.
    let dirs = match u16_at(bytes, opt).ok_or_else(bad)? {
        0x20B => opt + 112,
        0x10B => opt + 96,
        m => bail!("unknown optional header magic {m:#06x}"),
    };
    let sections = opt + opt_size;
    let export_rva = u32_at(bytes, dirs).ok_or_else(bad)?;
    if export_rva == 0 {
        return Ok(false);
    }
    let export = rva_offset(bytes, sections, count, export_rva).ok_or_else(bad)?;
    let names = u32_at(bytes, export + 24).ok_or_else(bad)? as usize;
    let names_rva = u32_at(bytes, export + 32).ok_or_else(bad)?;
    let table = rva_offset(bytes, sections, count, names_rva).ok_or_else(bad)?;
    for i in 0..names {
        let rva = u32_at(bytes, table + i * 4).ok_or_else(bad)?;
        let at = rva_offset(bytes, sections, count, rva).ok_or_else(bad)?;
        let found = bytes
            .get(at..)
            .and_then(|s| s.split(|b| *b == 0).next())
            .ok_or_else(bad)?;
        if found == name.as_bytes() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Checks one PE file.
pub fn inspect_pe(path: &Path) -> Result<PeInfo> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let info =
        pe_info(&bytes).with_context(|| format!("{} is not a usable PE file", path.display()))?;
    if info.kind == PeKind::Exe {
        let named = path.file_name().is_some_and(|n| n == HOST_EXE);
        if !named || info.arch != PeArch::X86_64 {
            bail!(
                "{} is a Windows program; only the 64-bit {HOST_EXE} helper is accepted",
                path.display()
            );
        }
        return Ok(info);
    }
    let entry = crate::launch::stand_in_lib::ENTRY_SYMBOL;
    let exported = pe_exports_symbol(&bytes, entry)
        .with_context(|| format!("{} has no readable export table", path.display()))?;
    if !exported {
        bail!(
            "{} does not export {entry}; it is not a stand-in steamclient DLL",
            path.display()
        );
    }
    Ok(info)
}

#[cfg(test)]
pub(crate) mod tests;
