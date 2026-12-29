use super::Result;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::Mutex,
    time::Instant,
};

// Largest resident set seen for each subcommand since the last call to peak_memory.
/// MiB that every dvn process may use, which it is told and then held to.
pub(super) static MEMORY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
pub(super) fn check_memory(peaks: &BTreeMap<String, u64>, limit: Option<&u64>) -> Result<()> {
    let Some(limit) = limit else {
        return Ok(());
    };
    match peaks.iter().find(|(_, peak)| **peak > limit << 20) {
        Some((command, peak)) => {
            Err(format!("{command} used {} KiB of {limit} MiB", peak >> 10).into())
        }
        None if peaks.is_empty() => Err("this system reports no peak memory".into()),
        None => Ok(()),
    }
}
static PEAKS: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());
pub(super) fn peak_memory() -> BTreeMap<String, u64> {
    std::mem::take(&mut PEAKS.lock().unwrap())
}

#[cfg(windows)]
fn reap(mut child: Child) -> Result<(ExitStatus, Option<u64>)> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle};
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        faults: u32,
        // Peak working set comes first, followed by seven further SIZE_T counters.
        values: [usize; 8],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn K32GetProcessMemoryInfo(process: *mut c_void, out: *mut Counters, size: u32) -> i32;
    }
    let status = child.wait()?;
    let size = size_of::<Counters>() as u32;
    let mut counters = Counters {
        size,
        ..Default::default()
    };
    // SAFETY: the child handle stays open until drop and the record matches its size field.
    let ok = unsafe { K32GetProcessMemoryInfo(child.as_raw_handle(), &mut counters, size) };
    Ok((status, (ok != 0).then_some(counters.values[0] as u64)))
}

#[cfg(unix)]
fn reap(child: Child) -> Result<(ExitStatus, Option<u64>)> {
    use std::os::unix::process::ExitStatusExt;
    let mut status = 0;
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: the pid belongs to an unreaped child and both outputs are writable.
    if unsafe { libc::wait4(child.id() as i32, &mut status, 0, usage.as_mut_ptr()) } == -1 {
        return Err(std::io::Error::last_os_error().into());
    }
    // SAFETY: wait4 succeeded and the record was zeroed beforehand.
    let peak = unsafe { usage.assume_init() }.ru_maxrss as u64;
    let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
    Ok((ExitStatus::from_raw(status), Some(peak * unit)))
}
pub(super) fn command(bin: &Path, cwd: &Path, args: &[&str]) -> Result<f64> {
    let start = Instant::now();
    let mut child = Command::new(bin);
    if let Some(mib) = MEMORY.get() {
        child.env("DVN_MEMORY", mib.to_string());
    }
    let mut child = child
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Drain both pipes together so that a full one cannot stall the child.
    let mut stderr = child.stderr.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).map(|_| bytes)
    });
    std::io::copy(&mut stdout, &mut std::io::sink())?;
    let errors = errors.join().map_err(|_| "stderr reader panicked")??;
    let (status, peak) = reap(child)?;
    let ms = start.elapsed().as_secs_f64() * 1000.;
    if let Some(peak) = peak {
        let mut peaks = PEAKS.lock().unwrap();
        let entry = peaks.entry(args[0].to_owned()).or_default();
        *entry = peak.max(*entry);
    }
    if !status.success() {
        return Err(format!("{args:?}: {}", String::from_utf8_lossy(&errors)).into());
    }
    Ok(ms)
}

#[cfg(unix)]
pub(super) fn allocated(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).ok()?.blocks().checked_mul(512)
}

#[cfg(windows)]
pub(super) fn allocated(path: &Path) -> Option<u64> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle};
    #[repr(C)]
    struct Info {
        allocation: i64,
        eof: i64,
        links: u32,
        delete_pending: u8,
        directory: u8,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: *mut c_void,
            class: i32,
            info: *mut Info,
            size: u32,
        ) -> i32;
    }
    let file = File::open(path).ok()?;
    let mut info = std::mem::MaybeUninit::<Info>::uninit();
    // SAFETY: FileStandardInfo (1) writes a FILE_STANDARD_INFO to the supplied buffer.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            1,
            info.as_mut_ptr(),
            size_of::<Info>() as u32,
        )
    } == 0
    {
        return None;
    }
    // SAFETY: the call succeeded, so allocation size is initialized.
    u64::try_from(unsafe { info.assume_init() }.allocation).ok()
}
pub(super) fn storage(dir: &Path) -> Result<(Value, Option<u64>)> {
    let mut sizes = BTreeMap::new();
    let mut allocation = Some(0u64);
    for kind in [
        "packs",
        "indexes",
        "manifests",
        "states",
        "commits",
        "other",
    ] {
        sizes.insert(kind, 0u64);
    }
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(path) = dirs.pop() {
        for item in fs::read_dir(path)? {
            let item = item?;
            if item.file_type()?.is_dir() {
                dirs.push(item.path());
                continue;
            }
            let path = item.path();
            allocation = allocation.and_then(|n| n.checked_add(allocated(&path)?));
            let rel = path.strip_prefix(dir)?;
            let first = rel
                .components()
                .next()
                .unwrap()
                .as_os_str()
                .to_str()
                .unwrap_or("");
            let kind = match first {
                "packs" if path.extension().is_some_and(|e| e == "idx") => "indexes",
                "packs" => "packs",
                "manifests" => "manifests",
                "states" => "states",
                "commits" => "commits",
                _ => "other",
            };
            *sizes.get_mut(kind).unwrap() += item.metadata()?.len();
        }
    }
    Ok((json!(sizes), allocation))
}
