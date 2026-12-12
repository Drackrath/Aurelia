//! Daemon lifetime tied to one process.

/// Block until `pid` exits.
///
/// False when it can't be watched.
pub(crate) fn wait_for_exit(pid: u32) -> bool {
    imp::wait_for_exit(pid)
}

/// Unix polling interval.
#[cfg(unix)]
const POLL: std::time::Duration = std::time::Duration::from_millis(500);

/// Unix pid; rejects 0, overflow.
#[cfg(unix)]
fn unix_pid(pid: u32) -> Option<libc::pid_t> {
    // 0 or negative signals a group
    libc::pid_t::try_from(pid).ok().filter(|p| *p > 0)
}

/// Whether `pid` exists; EPERM counts.
#[cfg(unix)]
fn unix_alive(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only checks existence.
    let r = unsafe { libc::kill(pid, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Poll until `pid` is gone.
#[cfg(unix)]
fn poll_until_gone(pid: libc::pid_t) -> bool {
    while unix_alive(pid) {
        std::thread::sleep(POLL);
    }
    true
}

#[cfg(target_os = "linux")]
mod imp {
    /// pidfd first: immune to pid reuse.
    pub(super) fn wait_for_exit(pid: u32) -> bool {
        let Some(pid) = super::unix_pid(pid) else {
            return false;
        };
        // SAFETY: plain syscall, fd or -1.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if fd < 0 {
            return match std::io::Error::last_os_error().raw_os_error() {
                Some(libc::ESRCH) => true,
                // Kernel before 5.3
                _ => super::poll_until_gone(pid),
            };
        }
        let fd = fd as libc::c_int;
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let exited = loop {
            // SAFETY: one valid pollfd, no timeout.
            let r = unsafe { libc::poll(&mut pfd, 1, -1) };
            if r > 0 {
                break true;
            }
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                break false;
            }
        };
        // SAFETY: fd is ours, closed once.
        unsafe { libc::close(fd) };
        exited || super::poll_until_gone(pid)
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
mod imp {
    pub(super) fn wait_for_exit(pid: u32) -> bool {
        super::unix_pid(pid).is_some_and(super::poll_until_gone)
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Threading::{
        INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    /// The open handle pins the process.
    pub(super) fn wait_for_exit(pid: u32) -> bool {
        // SAFETY: plain call, null on failure.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            // Invalid parameter: no such process
            // SAFETY: reads this thread's last error.
            return unsafe { GetLastError() } == ERROR_INVALID_PARAMETER;
        }
        // SAFETY: handle valid until closed.
        let waited = unsafe { WaitForSingleObject(handle, INFINITE) };
        // SAFETY: closed exactly once.
        unsafe { CloseHandle(handle) };
        waited == WAIT_OBJECT_0
    }
}
