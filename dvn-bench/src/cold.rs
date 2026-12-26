//! Unchanged-commit scans against a sequential read, with the input cached and uncached.
//! Only the fixture leaves the cache. System caches are never flushed.
use super::{Config, Result, command, digest};
use serde_json::json;
use std::{
    fs::{self, File},
    io::{self, Read},
    path::Path,
    time::Instant,
};

/// Drop one file from the page cache.
#[cfg(windows)]
fn evict(path: &Path) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const NO_BUFFERING: u32 = 0x2000_0000;
    // An unbuffered open makes the file system purge this file's cached pages,
    // provided that nothing else has it open.
    File::options()
        .read(true)
        .custom_flags(NO_BUFFERING)
        .open(path)
        .map(drop)
}
#[cfg(target_os = "linux")]
fn evict(path: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let file = File::open(path)?;
    // SAFETY: the descriptor is live and the call takes only scalar arguments.
    match unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) } {
        0 => Ok(()),
        e => Err(io::Error::from_raw_os_error(e)),
    }
}
#[cfg(not(any(windows, target_os = "linux")))]
fn evict(_: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
fn read(path: &Path) -> io::Result<f64> {
    let start = Instant::now();
    let mut file = File::open(path)?;
    let mut slab = vec![0; 1 << 20];
    while file.read(&mut slab)? > 0 {}
    std::hint::black_box(&slab);
    Ok(start.elapsed().as_secs_f64() * 1000.)
}
pub(super) fn run(dir: &Path, bin: &Path, c: &Config, threads: usize) -> Result<()> {
    let data = dir.join("data");
    fs::remove_file(dir.join("edited"))?;
    command(bin, dir, &["init", "--profile", &c.profile])?;
    command(bin, dir, &["add", "--", "data"])?;
    command(bin, dir, &["commit", "-a", "-m", "initial"])?;
    // Pages that still await writing cannot be evicted.
    File::options().write(true).open(&data)?.sync_all()?;
    let hash = digest(bin)?;
    let threads_arg = threads.to_string();
    for i in 0..c.warmups + c.runs {
        let mut ms = [0.; 4];
        // Alternate the order so that drift affects both sides alike.
        for step in 0..4 {
            let n = if i % 2 == 0 { step } else { 3 - step };
            let cold = n < 2;
            if cold {
                evict(&data)?;
            } else {
                read(&data)?;
            }
            ms[n as usize] = if n % 2 == 0 {
                read(&data)?
            } else {
                command(
                    bin,
                    dir,
                    &[
                        "commit",
                        "-a",
                        "-m",
                        "same",
                        "--threads",
                        &threads_arg,
                        "--device",
                        &c.device,
                    ],
                )?
            };
        }
        if i >= c.warmups {
            println!(
                "{}",
                json!({"schema_version":1,"case":"scan","iteration":i-c.warmups+1,"seed":c.seed,"size":c.size,
                "os":std::env::consts::OS,"profile":c.profile,"data":c.data,"threads":threads,"device":c.device,"binary_blake3":hash,
                "eviction":"fixture file only","cold_read_ms":ms[0],"cold_noop_commit_ms":ms[1],
                "warm_read_ms":ms[2],"warm_noop_commit_ms":ms[3],
                "cold_percent_of_read":100.*ms[0]/ms[1],"warm_percent_of_read":100.*ms[2]/ms[3]})
            );
        }
    }
    Ok(())
}
