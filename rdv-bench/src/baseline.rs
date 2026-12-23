use super::{Config, Result, digest};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
    time::Instant,
};

#[cfg(target_os = "linux")]
pub(super) fn clone_file(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let src = File::open(src)?;
    let dst = File::create_new(dst)?;
    // SAFETY: FICLONE takes two live file descriptors as scalar arguments.
    if unsafe { libc::ioctl(dst.as_raw_fd(), libc::FICLONE, src.as_raw_fd()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    dst.sync_all()
}
#[cfg(target_os = "macos")]
pub(super) fn clone_file(src: &Path, dst: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let src = CString::new(src.as_os_str().as_bytes())?;
    let target = CString::new(dst.as_os_str().as_bytes())?;
    // SAFETY: valid C path strings, destination is a new path in the private fixture.
    if unsafe { libc::clonefile(src.as_ptr(), target.as_ptr(), 0) } == -1 {
        return Err(io::Error::last_os_error());
    }
    File::open(dst)?.sync_all()
}
#[cfg(windows)]
pub(super) fn clone_file(src: &Path, dst: &Path) -> io::Result<()> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle};
    #[repr(C)]
    struct Extents {
        source: *mut c_void,
        from: i64,
        to: i64,
        count: i64,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(
            device: *mut c_void,
            code: u32,
            input: *const Extents,
            input_len: u32,
            out: *mut c_void,
            out_len: u32,
            written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }
    let source = File::open(src)?;
    let target = File::create_new(dst)?;
    let len = source.metadata()?.len();
    target.set_len(len)?;
    let range = Extents {
        source: source.as_raw_handle(),
        from: 0,
        to: 0,
        count: len as i64,
    };
    let mut written = 0;
    // SAFETY: synchronous call with valid handles, the SDK's DUPLICATE_EXTENTS_DATA
    // layout and a writable DWORD result. No output data buffer is requested.
    let ok = unsafe {
        DeviceIoControl(
            target.as_raw_handle(),
            0x98344,
            &range,
            size_of::<Extents>() as u32,
            std::ptr::null_mut(),
            0,
            &mut written,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    target.sync_all()
}
fn consume(path: &Path, mut act: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
    let mut f = File::open(path)?;
    let mut slab = vec![0; 1024 * 1024];
    loop {
        let n = f.read(&mut slab)?;
        if n == 0 {
            return Ok(());
        }
        act(&slab[..n])?
    }
}
pub(super) fn run(dir: &Path, c: &Config, hash: &str) -> Result<Value> {
    let src = dir.join("data");
    let start = Instant::now();
    consume(&src, |b| {
        std::hint::black_box(b);
        Ok(())
    })?;
    let read_ms = start.elapsed().as_secs_f64() * 1000.;
    let start = Instant::now();
    let copy = dir.join("copy");
    let mut out = File::create_new(&copy)?;
    consume(&src, |b| out.write_all(b))?;
    out.sync_all()?;
    drop(out);
    let copy_ms = start.elapsed().as_secs_f64() * 1000.;
    if digest(&copy)? != hash {
        return Err("durable copy digest mismatch".into());
    }
    // The fair control for a restore: read, hash, write and sync in one stream.
    let start = Instant::now();
    let verified = dir.join("verified-copy");
    let mut out = File::create_new(&verified)?;
    let mut h = blake3::Hasher::new();
    consume(&src, |b| {
        h.update(b);
        out.write_all(b)
    })?;
    out.sync_all()?;
    let verified_ms = start.elapsed().as_secs_f64() * 1000.;
    if h.finalize().to_hex().as_str() != hash {
        return Err("verified copy digest mismatch".into());
    }
    drop(out);
    std::fs::remove_file(verified)?;
    let mut slab = vec![0; c.size.min(1 << 20) as usize];
    File::open(&src)?.read_exact(&mut slab)?;
    let start = Instant::now();
    let mut h = blake3::Hasher::new();
    let mut left = c.size;
    while left > 0 {
        let n = left.min(slab.len() as u64);
        h.update(&slab[..n as usize]);
        left -= n;
    }
    std::hint::black_box(h.finalize());
    let hash_ms = start.elapsed().as_secs_f64() * 1000.;
    let mut lens = Vec::new();
    let start = Instant::now();
    let size = rdv_core::boundaries(
        File::open(&src)?,
        if c.profile == "cdc" {
            rdv_core::Profile::Gear
        } else {
            rdv_core::Profile::Fixed
        },
        |b| {
            lens.push(b.len());
            Ok(())
        },
    )?;
    let scanner_ms = start.elapsed().as_secs_f64() * 1000.;
    if size != c.size {
        return Err("scanner lost bytes".into());
    }
    lens.sort_unstable();
    let percentile = |p: usize| lens[(lens.len() - 1) * p / 100];
    let start = Instant::now();
    let mut encoded = 0usize;
    let mut frame = Vec::new();
    consume(&src, |b| {
        frame.clear();
        frame.reserve(zstd_safe::compress_bound(b.len()));
        encoded += zstd_safe::compress(&mut frame, b, 3)
            .map_err(|_| std::io::Error::other("zstd failed"))?;
        Ok(())
    })?;
    let zstd_ms = start.elapsed().as_secs_f64() * 1000.;
    let clone = dir.join("clone");
    let start = Instant::now();
    let probe = match clone_file(&src, &clone) {
        Ok(()) => {
            let ms = start.elapsed().as_secs_f64() * 1000.;
            if digest(&clone)? != hash {
                return Err("incorrect filesystem clone".into());
            }
            let edited = dir.join("edited");
            let mut source = File::options().write(true).truncate(true).open(&src)?;
            consume(&edited, |b| source.write_all(b))?;
            source.sync_all()?;
            drop(source);
            if digest(&clone)? != hash {
                return Err("clone changed on source overwrite".into());
            }
            let mut f = File::options().write(true).open(&clone)?;
            f.write_all(b"clone")?;
            f.sync_all()?;
            if digest(&src)? != digest(&edited)? {
                return Err("source changed on clone overwrite".into());
            }
            json!({"supported":true,"ms":ms,"shared_extent_bytes":null})
        }
        Err(e) => json!({"supported":false,"error":e.to_string(),"os_error":e.raw_os_error()}),
    };
    Ok(
        json!({"schema_version":1,"case":"baseline","seed":c.seed,"size":size,"os":std::env::consts::OS,"profile":c.profile,
        "cache":"uncontrolled","read_ms":read_ms,"durable_copy_ms":copy_ms,"verified_copy_ms":verified_ms,"data":c.data,"memory_hash_ms":hash_ms,
        "read_and_scan_ms":scanner_ms,"read_and_zstd_ms":zstd_ms,"zstd_bytes":encoded,"chunks":lens.len(),
        "p10_bytes":percentile(10),"p50_bytes":percentile(50),"p90_bytes":percentile(90),"max_bytes":lens.last(),
        "clone":probe,"raw_blake3":hash,"correct":true}),
    )
}
