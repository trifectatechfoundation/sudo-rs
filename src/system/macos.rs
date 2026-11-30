use std::ffi::c_int;
use std::io;

use crate::cutils::set_errno;

use super::{Process, set_cloexec};

const EMPTY_FDINFO: libc::proc_fdinfo = libc::proc_fdinfo {
    proc_fd: -1,
    proc_fdtype: 0,
};

fn list_fds(
    mut query: impl FnMut(&mut [libc::proc_fdinfo]) -> io::Result<usize>,
) -> io::Result<Vec<libc::proc_fdinfo>> {
    let entry_size = size_of::<libc::proc_fdinfo>();
    let max_entries = c_int::MAX as usize / entry_size;
    let mut buffer = vec![EMPTY_FDINFO; 32];

    loop {
        let bytes = query(&mut buffer)?;
        if bytes > size_of_val(buffer.as_slice()) || bytes % entry_size != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid descriptor list size",
            ));
        }
        if bytes < size_of_val(buffer.as_slice()) {
            buffer.truncate(bytes / entry_size);
            return Ok(buffer);
        }

        // proc_pidfdlist clamps to the supplied buffer size without reporting
        // truncation, so treat a completely filled buffer as possibly truncated
        // and retry with a larger allocation.
        let next = buffer.len().saturating_mul(2).min(max_entries);
        if next == buffer.len() {
            return Err(io::Error::other("descriptor list is too large"));
        }
        buffer
            .try_reserve_exact(next - buffer.len())
            .map_err(io::Error::other)?;
        buffer.resize(next, EMPTY_FDINFO);
    }
}

/// Mark all open descriptors >= `lowfd` as CLOEXEC using `PROC_PIDLISTFDS`.
///
/// Returns `Ok(false)` if descriptor enumeration fails so the caller can fall
/// back to `/dev/fd`.
pub(super) fn mark_fds_as_cloexec(lowfd: c_int) -> io::Result<bool> {
    let pid = Process::process_id().inner();
    let fds = list_fds(|buffer| {
        let bytes = size_of_val(buffer) as c_int;
        // libproc's proc_pidinfo() returns 0 (not -1) on syscall error while
        // leaving errno set; clear errno first to distinguish an empty table
        // from an error.
        set_errno(0);
        // SAFETY: `buffer` is initialized, aligned, and `bytes` matches its
        // byte length (`buffer.len() <= c_int::MAX / size_of::<proc_fdinfo>()`).
        let filled = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDLISTFDS,
                0,
                buffer.as_mut_ptr().cast(),
                bytes,
            )
        };
        if filled < 0 {
            return Err(io::Error::last_os_error());
        }
        if filled == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(0) {
                return Err(err);
            }
        }
        Ok(filled as usize)
    });

    let Ok(fds) = fds else {
        return Ok(false);
    };

    for info in fds {
        if info.proc_fd >= lowfd {
            set_cloexec(info.proc_fd)?;
        }
    }

    Ok(true)
}
