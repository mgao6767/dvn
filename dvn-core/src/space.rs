use crate::{Error, Result};
use std::path::Path;
#[cfg(unix)]
pub fn available(dir: &Path) -> Option<u64> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    let path = CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut stat = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is NUL-terminated and stat is writable and correctly aligned.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: a successful statvfs call initialized the record.
    let stat = unsafe { stat.assume_init() };
    u64::try_from(u128::from(stat.f_bavail) * u128::from(stat.f_frsize)).ok()
}
#[cfg(windows)]
pub fn available(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            dir: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut bytes = 0;
    // SAFETY: the path and output are valid and the remaining outputs are optional.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut bytes,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(bytes)
}
/// Whether the drive is known to have no moving head, as an SSD. Unknown counts as no.
#[cfg(windows)]
pub fn seeks_freely(dir: &Path) -> bool {
    use std::{
        ffi::{OsString, c_void},
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            fs::OpenOptionsExt,
            io::AsRawHandle,
        },
        ptr::null_mut,
    };
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetVolumePathNameW(path: *const u16, volume: *mut u16, len: u32) -> i32;
        fn GetVolumeNameForVolumeMountPointW(at: *const u16, name: *mut u16, len: u32) -> i32;
        fn DeviceIoControl(
            device: *mut c_void,
            code: u32,
            input: *const c_void,
            input_len: u32,
            output: *mut c_void,
            output_len: u32,
            returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }
    #[repr(C)]
    #[derive(Default)]
    struct SeekPenalty {
        version: u32,
        size: u32,
        incurs: u8,
    }
    const QUERY_PROPERTY: u32 = 0x002d_1400;
    const SEEK_PENALTY_PROPERTY: u32 = 7;
    let Ok(dir) = std::path::absolute(dir) else {
        return false;
    };
    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut mount = vec![0u16; path.len() + 4];
    let mut name = [0u16; 64];
    // SAFETY: both inputs are NUL-terminated and both outputs are writable for their length.
    let found = unsafe {
        GetVolumePathNameW(path.as_ptr(), mount.as_mut_ptr(), mount.len() as u32) != 0
            && GetVolumeNameForVolumeMountPointW(mount.as_ptr(), name.as_mut_ptr(), 64) != 0
    };
    // The device itself has no trailing backslash.
    let end = name.iter().position(|c| *c == 0).unwrap_or(0);
    if !found || end == 0 {
        return false;
    }
    let device = OsString::from_wide(&name[..end - 1]);
    // No access rights are needed to ask about the device.
    let Ok(device) = std::fs::File::options().access_mode(0).open(device) else {
        return false;
    };
    let query = [SEEK_PENALTY_PROPERTY, 0, 0];
    let (mut answer, mut returned) = (SeekPenalty::default(), 0);
    // SAFETY: the handle is open, and both buffers match the lengths passed with them.
    let ok = unsafe {
        DeviceIoControl(
            device.as_raw_handle(),
            QUERY_PROPERTY,
            query.as_ptr().cast(),
            size_of_val(&query) as u32,
            (&raw mut answer).cast(),
            size_of::<SeekPenalty>() as u32,
            &mut returned,
            null_mut(),
        )
    };
    ok != 0 && returned >= 9 && answer.incurs == 0
}
#[cfg(target_os = "linux")]
pub fn seeks_freely(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(device) = std::fs::metadata(dir).map(|m| m.dev()) else {
        return false;
    };
    let block = format!(
        "/sys/dev/block/{}:{}",
        libc::major(device),
        libc::minor(device)
    );
    // A partition keeps this setting in the directory of its whole disk.
    ["queue/rotational", "../queue/rotational"]
        .iter()
        .find_map(|name| std::fs::read_to_string(Path::new(&block).join(name)).ok())
        .is_some_and(|text| text.trim() == "0")
}
/// macOS tells the kind of a drive only through its registry of devices. One case needs
/// none of it: a Mac with a processor of Apple starts from an SSD that is built in, so a
/// folder on the drive of the system is on that SSD. Any other drive counts as unknown.
#[cfg(target_os = "macos")]
pub fn seeks_freely(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let device = |path: &Path| std::fs::metadata(path).map(|m| m.dev()).ok();
    let Some(here) = device(dir) else {
        return false;
    };
    // The files of users are on a volume of their own, on the same drive as the system.
    cfg!(target_arch = "aarch64")
        && ["/", "/System/Volumes/Data"]
            .iter()
            .any(|system| device(Path::new(system)) == Some(here))
}
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn seeks_freely(_: &Path) -> bool {
    false
}
/// Memory that this process may use, as far as the system tells.
pub fn memory() -> Option<u64> {
    let installed = installed_memory();
    #[cfg(target_os = "linux")]
    let installed = {
        let limit = cgroup_limit(|path| std::fs::read_to_string(path).ok());
        installed.into_iter().chain(limit).min()
    };
    installed
}
#[cfg(windows)]
fn installed_memory() -> Option<u64> {
    #[repr(C)]
    #[derive(Default)]
    struct Status {
        length: u32,
        load: u32,
        installed: u64,
        others: [u64; 6],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(status: *mut Status) -> i32;
    }
    let mut status = Status {
        length: size_of::<Status>() as u32,
        ..Status::default()
    };
    // SAFETY: the record has the MEMORYSTATUSEX layout and states its own length.
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status.installed)
}
#[cfg(unix)]
fn installed_memory() -> Option<u64> {
    // SAFETY: both calls only read system settings. An unknown one returns -1.
    let (pages, size) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    u64::try_from(pages)
        .ok()?
        .checked_mul(u64::try_from(size).ok()?)
}
/// The strictest memory limit of the control groups around this process, as containers and
/// service managers set it. `read` returns the contents of a file.
#[cfg(any(target_os = "linux", test))]
fn cgroup_limit(read: impl Fn(&str) -> Option<String>) -> Option<u64> {
    let groups = read("/proc/self/cgroup")?;
    let mut found: Option<u64> = None;
    for line in groups.lines() {
        // Each line is hierarchy:controllers:path. Version 2 has no controllers.
        let mut fields = line.splitn(3, ':');
        let (_, controllers, path) = (fields.next()?, fields.next()?, fields.next()?);
        let (root, name) = if controllers.is_empty() {
            ("/sys/fs/cgroup", "memory.max")
        } else if controllers.split(',').any(|c| c == "memory") {
            ("/sys/fs/cgroup/memory", "memory.limit_in_bytes")
        } else {
            continue;
        };
        // Inside a container the path may not exist, but its root holds the limit.
        let mut group = path.trim_end_matches('/');
        loop {
            // Version 2 writes "max" and version 1 a huge number where nothing is set.
            let limit = read(&format!("{root}{group}/{name}"));
            let limit = limit.and_then(|text| text.trim().parse::<u64>().ok());
            found = found.into_iter().chain(limit).min();
            let Some(end) = group.rfind('/') else { break };
            group = &group[..end];
        }
    }
    found
}
pub fn check(dir: &Path, needed: u64) -> Result<()> {
    if let Some(free) = available(dir)
        && free < needed
    {
        return Err(Error::unsupported(format!(
            "restoring needs {needed} bytes on {}, and {free} are free",
            dir.display()
        ))
        .named("no-space"));
    }
    Ok(())
}
pub fn device(dir: &Path) -> Result<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(std::fs::metadata(dir)?.dev())
    }
    #[cfg(windows)]
    {
        let _ = dir;
        Ok(0)
    } // volume mount points and junctions are rejected by path validation.
}
#[cfg(test)]
mod tests {
    use super::*;
    fn limit(files: &[(&str, &str)]) -> Option<u64> {
        let find = |path: &str| files.iter().find(|(name, _)| *name == path);
        cgroup_limit(|path| find(path).map(|(_, text)| text.to_string()))
    }
    #[test]
    fn control_groups_limit_memory() {
        let own = ("/proc/self/cgroup", "0::/a/b\n");
        assert_eq!(limit(&[]), None);
        assert_eq!(limit(&[own]), None);
        assert_eq!(
            limit(&[own, ("/sys/fs/cgroup/a/b/memory.max", "max\n")]),
            None
        );
        // The strictest group counts, wherever it is.
        let outer = ("/sys/fs/cgroup/a/memory.max", "300\n");
        let inner = ("/sys/fs/cgroup/a/b/memory.max", "500\n");
        assert_eq!(limit(&[own, outer, inner]), Some(300));
        // A container may see only its root.
        assert_eq!(
            limit(&[own, ("/sys/fs/cgroup/memory.max", "77\n")]),
            Some(77)
        );
        let old = ("/proc/self/cgroup", "5:cpu:/x\n4:hugetlb,memory:/y\n");
        let file = ("/sys/fs/cgroup/memory/y/memory.limit_in_bytes", "123\n");
        assert_eq!(limit(&[old, file]), Some(123));
    }
    #[test]
    fn this_machine_reports_its_memory() {
        assert!(memory().is_none_or(|bytes| bytes > 64 << 20));
    }
}
