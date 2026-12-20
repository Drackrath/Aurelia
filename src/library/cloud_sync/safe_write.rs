//! Symlink-safe Cloud file writes.

use super::*;

/// Download target and its strict root.
pub(super) struct LocalTarget<'a> {
    pub path: &'a Path,
    /// Remote root: no-link writes.
    pub strict: Option<PathBuf>,
}

/// Plain file name under `root`, unlinked.
pub fn file_below(root: &Path, name: &str) -> Result<PathBuf> {
    let plain = |part: &str| !part.is_empty() && part != "." && part != "..";
    if name.contains(['\\', '\0', ':']) || !name.split('/').all(plain) {
        bail!("bad Cloud file name '{name}'");
    }
    let path = root.join(name);
    match first_link_below(root, &path) {
        Some(link) => bail!("{} is a symlink", link.display()),
        None => Ok(path),
    }
}

/// First symlink from `root` to `path`.
pub fn first_link_below(root: &Path, path: &Path) -> Option<PathBuf> {
    let rel = path.strip_prefix(root).ok()?;
    let mut current = root.to_path_buf();
    for part in rel.components() {
        current.push(part);
        if std::fs::symlink_metadata(&current).is_ok_and(|m| m.file_type().is_symlink()) {
            return Some(current);
        }
    }
    None
}

/// Write via a new temp file.
pub fn write_fresh(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".aurelia-tmp");
    let tmp = PathBuf::from(tmp);
    let _ = std::fs::remove_file(&tmp);
    let result = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| f.write_all(data))
        .and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Write below `root`, links never followed.
#[cfg(unix)]
pub fn write_under(root: &Path, path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::ffi::{CString, OsStr};
    use std::io::{Error, ErrorKind, Write};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;

    let rel = path
        .strip_prefix(root)
        .map_err(|_| Error::new(ErrorKind::InvalidInput, "path is outside the root"))?;
    let parts: Vec<_> = rel.components().map(|c| c.as_os_str().to_owned()).collect();
    let Some((name, dirs)) = parts.split_last() else {
        return Err(Error::new(ErrorKind::InvalidInput, "empty path"));
    };
    let c = |s: &OsStr| {
        CString::new(s.as_bytes()).map_err(|_| Error::new(ErrorKind::InvalidInput, "NUL in name"))
    };
    let open_dir = |at: libc::c_int, name: &CString, follow: bool| -> std::io::Result<OwnedFd> {
        let mut flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
        if !follow {
            flags |= libc::O_NOFOLLOW;
        }
        // SAFETY: valid fd and C string.
        let fd = unsafe { libc::openat(at, name.as_ptr(), flags) };
        if fd < 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: fresh fd we own.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    };
    std::fs::create_dir_all(root)?;
    // Root may be a link.
    let mut dir = open_dir(libc::AT_FDCWD, &c(root.as_os_str())?, true)?;
    for part in dirs {
        let part = c(part)?;
        dir = match open_dir(dir.as_raw_fd(), &part, false) {
            Ok(fd) => fd,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                // SAFETY: valid fd and C string.
                if unsafe { libc::mkdirat(dir.as_raw_fd(), part.as_ptr(), 0o755) } != 0 {
                    let err = Error::last_os_error();
                    if err.kind() != ErrorKind::AlreadyExists {
                        return Err(err);
                    }
                }
                open_dir(dir.as_raw_fd(), &part, false)?
            }
            Err(e) => return Err(e),
        };
    }
    let target = c(name)?;
    let mut tmp_name = name.clone();
    tmp_name.push(".aurelia-tmp");
    let tmp = c(&tmp_name)?;
    // SAFETY: valid fd and C string.
    unsafe { libc::unlinkat(dir.as_raw_fd(), tmp.as_ptr(), 0) };
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: valid fd and C string.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), tmp.as_ptr(), flags, 0o644 as libc::c_uint) };
    if fd < 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: fresh fd we own.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    let written = file.write_all(data);
    drop(file);
    let renamed = written.and_then(|()| {
        // SAFETY: valid fds and C strings.
        let rc = unsafe {
            libc::renameat(
                dir.as_raw_fd(),
                tmp.as_ptr(),
                dir.as_raw_fd(),
                target.as_ptr(),
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(Error::last_os_error())
        }
    });
    if renamed.is_err() {
        // SAFETY: valid fd and C string.
        unsafe { libc::unlinkat(dir.as_raw_fd(), tmp.as_ptr(), 0) };
    }
    renamed
}

/// Non-Unix: plain fresh write.
#[cfg(not(unix))]
pub fn write_under(_root: &Path, path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    write_fresh(path, data)
}
