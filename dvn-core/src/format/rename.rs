//! Publish a private file or move a working file within one filesystem.
//! Checkout relies on exactly one name surviving a move. Publication
//! can leave the private temporary name behind after a crash.
use std::{io, path::Path};

#[cfg(unix)]
use std::fs;
#[cfg(windows)]
use std::path::PathBuf;

/// Move a file within its volume. Both paths must be absolute and in verbatim form.
#[cfg(windows)]
fn move_file(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    let wide = |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain([0]).collect() };
    let (a, b) = (wide(from), wide(to));
    // SAFETY: source and destination remain NUL-terminated UTF-16 buffers throughout the call.
    if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), 8 | u32::from(replace)) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Both paths have already been made absolute and verbatim on Windows.
pub(super) fn rename_record(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return move_file(from, to, true);
    #[cfg(unix)]
    fs::rename(from, to)
}

#[cfg(windows)]
fn move_entry(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
    let verbatim = |path: &Path| -> io::Result<PathBuf> {
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        Ok(parent.canonicalize()?.join(name))
    };
    move_file(&verbatim(from)?, &verbatim(to)?, replace)
}

/// A backup or a working file cannot have two names at an interruption.
pub(crate) fn move_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return move_entry(from, to, false);
    #[cfg(unix)]
    match rename_exclusive(from, to) {
        Err(e)
            if matches!(
                e.raw_os_error(),
                Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP)
            ) =>
        {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "this filesystem does not support exclusive rename",
            ))
        }
        result => result,
    }
}

/// Give a complete private file its final name. A hard link claims
/// the name in one step even where exclusive rename is unavailable.
pub(crate) fn install_file(tmp: &Path, path: &Path, replace: bool) -> io::Result<()> {
    #[cfg(windows)]
    return move_entry(tmp, path, replace);
    #[cfg(unix)]
    if replace {
        fs::rename(tmp, path)
    } else {
        match move_exclusive(tmp, path) {
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                fs::hard_link(tmp, path)?;
                super::stop("linked-file");
                fs::remove_file(tmp)
            }
            result => result,
        }
    }
}

#[cfg(unix)]
fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    #[cfg(feature = "fault-injection")]
    if super::io_fault("exclusive-rename").is_err() {
        return Err(io::Error::from_raw_os_error(libc::ENOSYS));
    }
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both paths are NUL-terminated strings that outlive the call.
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    // SAFETY: as above.
    #[cfg(target_os = "macos")]
    let status = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    return Err(io::Error::from_raw_os_error(libc::ENOSYS));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
