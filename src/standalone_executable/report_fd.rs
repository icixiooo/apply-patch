//! Borrow a descriptor supplied by the caller. No handle conversion or close:
//! on Windows this is a CRT descriptor, not a Win32 HANDLE.

use std::io::{self, Write};

pub(super) struct ReportWriter(libc::c_int);

impl ReportWriter {
    pub(super) fn from_env() -> Option<Self> {
        let fd = std::env::var("APPLY_PATCH_REPORT_FD").ok()?.parse().ok()?;
        // A malformed setting must never redirect a report to a standard stream.
        (fd >= 3).then_some(Self(fd))
    }
}

impl Write for ReportWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // Windows _write takes an unsigned count but returns a signed int.
        let len = bytes.len().min(libc::c_int::MAX as usize);
        // SAFETY: the buffer is valid for len bytes and write does not retain it.
        // On MSVC, make a missing descriptor a write error instead of an abort.
        #[cfg(all(windows, target_env = "msvc"))]
        let previous =
            unsafe { _set_thread_local_invalid_parameter_handler(Some(ignore_invalid_fd)) };
        let n = unsafe { libc::write(self.0, bytes.as_ptr().cast(), len as _) };
        #[cfg(all(windows, target_env = "msvc"))]
        unsafe {
            _set_thread_local_invalid_parameter_handler(previous)
        };
        if n < 0 {
            #[cfg(unix)]
            return Err(io::Error::last_os_error());
            #[cfg(windows)]
            return Err(io::Error::other("report descriptor write failed"));
        }
        Ok(n as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(all(windows, target_env = "msvc"))]
type Handler = extern "C" fn(*const u16, *const u16, *const u16, u32, usize);

#[cfg(all(windows, target_env = "msvc"))]
unsafe extern "C" {
    fn _set_thread_local_invalid_parameter_handler(handler: Option<Handler>) -> Option<Handler>;
}

#[cfg(all(windows, target_env = "msvc"))]
extern "C" fn ignore_invalid_fd(_: *const u16, _: *const u16, _: *const u16, _: u32, _: usize) {}
