//! All data generation and independent validation are outside command timings.
mod baseline;
mod clones;
mod cold;
#[cfg(feature = "cuda")]
mod gpu;
mod history;
mod sweep;
mod trees;
use clap::{Args, Parser, Subcommand};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::Mutex,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const BLOCK: usize = 262144;
struct Config {
    case: String,
    data: String,
    profile: String,
    storage: String,
    threads: Vec<usize>,
    size: u64,
    seed: u64,
    runs: u32,
    warmups: u32,
    generations: u32,
    device: String,
}
/// Benchmark runner for dvn. It makes its own data in a scratch folder, runs the dvn beside
/// it and prints one JSON line for each result
#[derive(Parser)]
#[command(
    name = "dvn-bench",
    bin_name = "dvn-bench",
    version,
    max_term_width = 100
)]
struct Cli {
    #[command(subcommand)]
    op: Op,
}
#[derive(Subcommand)]
enum Op {
    /// Time the commands of dvn on one case
    Run(Options),
    /// Make the data of a case and keep it
    Generate(Options),
    /// Time plain copies and other ways of storing versions
    Baseline(Options),
    /// Compare chunk sizes and storage policies over several generations
    Sweep(Options),
    /// Time status and commit with a cold cache
    Scan(Options),
    /// Compare block clones with copies and dvn
    Clone(Options),
    /// Time hashing on a device. Needs a build with the cuda feature
    Gpu(Options),
    /// Summarise the lines that earlier runs printed
    Report {
        #[arg(long, value_name = "FILE")]
        input: String,
    },
}
#[derive(Args)]
struct Options {
    /// Size of the data, in bytes or with KiB, MiB, GiB or TiB
    #[arg(long, default_value = "64MiB", value_parser = bytes)]
    size: u64,
    /// The largest --size that is accepted, up to 1TiB
    #[arg(long, default_value = "1GiB", value_parser = bytes)]
    max_size: u64,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    /// What happens to the data between versions
    #[arg(long, default_value = "sparse", value_parser = cases())]
    case: String,
    /// What the data is like
    #[arg(long, default_value = "random")]
    #[arg(value_parser = ["random", "records", "csv", "runs", "zeros", "uncut"])]
    data: String,
    #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..=1000))]
    generations: u32,
    #[arg(long, default_value = "fixed", value_parser = ["fixed", "cdc"])]
    profile: String,
    #[arg(long, default_value = "compact", value_parser = ["compact", "raw"])]
    storage: String,
    /// Thread counts to run with, each from 1 to 256
    #[arg(long, default_value = "1", value_delimiter = ',', value_parser = threads)]
    threads: Vec<usize>,
    /// Memory limit for dvn in MiB. A command that exceeds it fails the run
    #[arg(long, value_name = "MIB", value_parser = mebibytes)]
    memory: Option<u64>,
    #[arg(long, default_value = "cpu", value_parser = ["cpu", "cuda"])]
    device: String,
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u32).range(0..=10))]
    warmups: u32,
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u32).range(1..=100))]
    runs: u32,
}
fn cases() -> clap::builder::PossibleValuesParser {
    let edits = [
        "sparse",
        "rewrite",
        "insert",
        "truncate",
        "append",
        "contiguous",
        "boundary",
        "fields",
        "random1",
        "delete-record",
        "add-column",
        "history",
    ];
    let all: Vec<&str> = edits.into_iter().chain(trees::CASES).collect();
    all.into()
}
fn bytes(text: &str) -> std::result::Result<u64, String> {
    let (number, unit) = ["TiB", "GiB", "MiB", "KiB"]
        .iter()
        .zip([1u64 << 40, 1 << 30, 1 << 20, 1 << 10])
        .find_map(|(unit, bytes)| text.strip_suffix(unit).map(|number| (number, bytes)))
        .unwrap_or((text, 1));
    let number = number.parse::<u64>().ok();
    number
        .and_then(|n| n.checked_mul(unit))
        .ok_or_else(|| "a number of bytes, or a number followed by KiB, MiB, GiB or TiB".into())
}
fn mebibytes(text: &str) -> std::result::Result<u64, String> {
    let number = text.strip_suffix("MiB").unwrap_or(text).parse();
    number.map_err(|_| "a number of MiB".into())
}
fn threads(text: &str) -> std::result::Result<usize, String> {
    let count = text.parse().ok().filter(|n| (1..=256).contains(n));
    count.ok_or_else(|| "threads must be 1 to 256".into())
}
fn config(options: Options) -> Result<Config> {
    if options.max_size > 1u64 << 40 || !(8..=options.max_size).contains(&options.size) {
        return Err("use 8 bytes through --max-size (default 1GiB, maximum 1TiB)".into());
    }
    if let Some(mib) = options.memory {
        MEMORY
            .set(mib)
            .map_err(|_| "the memory limit is set once")?
    }
    Ok(Config {
        case: options.case,
        data: options.data,
        profile: options.profile,
        storage: options.storage,
        threads: options.threads,
        size: options.size,
        seed: options.seed,
        runs: options.runs,
        warmups: options.warmups,
        generations: options.generations,
        device: options.device,
    })
}
fn free_bytes(p: &Path) -> Result<u64> {
    dvn_core::available_bytes(p)
        .ok_or_else(|| "cannot determine free space on the fixture volume".into())
}
struct Scratch {
    path: PathBuf,
    token: String,
}
impl Scratch {
    fn create(size: u64) -> Result<Self> {
        let root = env::temp_dir().canonicalize()?;
        if free_bytes(&root)? < size * 7 + (16 << 20) {
            return Err("insufficient free space for fixture, history and exports".into());
        }
        let token = format!(
            "dvn-bench-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        );
        let path = root.join(&token);
        fs::create_dir(&path)?;
        File::create_new(path.join("owner"))?.write_all(token.as_bytes())?;
        Ok(Self { path, token })
    }
    fn clean(self) -> Result<()> {
        if self.path.canonicalize()? != env::temp_dir().canonicalize()?.join(&self.token)
            || fs::read(self.path.join("owner"))? != self.token.as_bytes()
        {
            return Err("unowned benchmark directory".into());
        }
        fs::remove_dir_all(self.path)?;
        Ok(())
    }
}
fn next_word(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e3779b97f4a7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    z ^ (z >> 31)
}
/// Longer than the samples by which a commit judges whether a chunk compresses.
const PERIOD: usize = 100_003;
/// Random bytes that contain no Gear cut however often they repeat. All chunks then have
/// the greatest length and none compresses, which takes the most memory.
fn uncut(mut state: u64) -> Vec<u8> {
    loop {
        let mut period = vec![0; PERIOD];
        for part in period.chunks_mut(8) {
            part.copy_from_slice(&next_word(&mut state).to_le_bytes()[..part.len()])
        }
        let sample: Vec<u8> = period.iter().copied().cycle().take(4 << 20).collect();
        let mut chunks = 0;
        let counted = dvn_core::gear_boundaries(&sample[..], 262_144, |_| {
            chunks += 1;
            Ok(())
        });
        if counted.is_ok() && chunks == 4 {
            return period;
        }
    }
}
// Base contents by kind. "random" is the published SplitMix64 stream. The others imitate
// fixed-width records, text rows, long repeated runs and empty regions.
struct Contents {
    kind: String,
    state: u64,
    row: u64,
    pending: Vec<u8>,
    /// What "uncut" repeats.
    period: Vec<u8>,
}
impl Contents {
    fn fill(&mut self, buf: &mut [u8]) {
        if self.kind == "zeros" {
            return buf.fill(0);
        }
        if self.kind == "random" {
            for chunk in buf.chunks_mut(8) {
                chunk.copy_from_slice(&next_word(&mut self.state).to_le_bytes()[..chunk.len()])
            }
            return;
        }
        while self.pending.len() < buf.len() {
            let word = next_word(&mut self.state);
            let n = self.row;
            self.row += 1;
            match self.kind.as_str() {
                "records" => {
                    let mut row = [0u8; 64];
                    row[..8].copy_from_slice(&n.to_le_bytes());
                    row[8..16].copy_from_slice(&word.to_le_bytes());
                    row[16..24].copy_from_slice(&(word % 50).to_le_bytes());
                    row[24..32].copy_from_slice(&((word % 1_000_000) as f64 / 100.).to_le_bytes());
                    row[32..42].copy_from_slice(b"2026-12-22");
                    self.pending.extend(row)
                }
                "uncut" => {
                    if self.period.is_empty() {
                        self.period = uncut(word)
                    }
                    self.pending.extend(&self.period)
                }
                "csv" => self.pending.extend(
                    format!(
                        "{n},{},region {},{}\n",
                        word % 1_000_000,
                        word % 17,
                        word >> 40
                    )
                    .bytes(),
                ),
                _ => {
                    let len = 1 + (word >> 8) as usize % 65536;
                    self.pending.resize(self.pending.len() + len, word as u8)
                }
            }
        }
        buf.copy_from_slice(&self.pending[..buf.len()]);
        self.pending.drain(..buf.len());
    }
}
fn fixture(dir: &Path, c: &Config) -> Result<(String, String)> {
    let mut a = BufWriter::new(File::create_new(dir.join("data"))?);
    let mut b = BufWriter::new(File::create_new(dir.join("edited"))?);
    let mut edits = BufWriter::new(File::create_new(dir.join("edits.tsv"))?);
    writeln!(edits, "offset\tlength\toperation")?;
    let mut hashes = [blake3::Hasher::new(), blake3::Hasher::new()];
    let mut contents = Contents {
        kind: c.data.clone(),
        state: c.seed,
        row: 0,
        pending: Vec::new(),
        period: Vec::new(),
    };
    let mut replacement_state = c.seed ^ 0xa5a5a5a5a5a5a5a5;
    if c.case == "insert" {
        b.write_all(&[42])?;
        hashes[1].update(&[42]);
        writeln!(edits, "0\t1\tinsert 2a")?
    }
    let mut points = BTreeSet::new();
    if c.case == "boundary" {
        for at in [
            0,
            c.size / 2,
            c.size - 1,
            BLOCK as u64 - 1,
            BLOCK as u64,
            BLOCK as u64 + 1,
        ] {
            if at < c.size {
                points.insert(at);
            }
        }
    }
    if c.case == "fields" {
        let fields = c.size / 8;
        // Floyd sampling selects distinct aligned fields with bounded work.
        for end in fields - fields.min(1000)..fields {
            let candidate = next_word(&mut replacement_state) % (end + 1);
            if !points.insert(candidate * 8) {
                points.insert(end * 8);
            }
        }
    }
    let mut random_pos = if c.case == "random1" {
        next_word(&mut replacement_state) % 100
    } else {
        0
    };
    let mut random_group = 0;
    let mut offset = 0;
    let mut bytes = vec![0u8; BLOCK];
    while offset < c.size {
        let n = (c.size - offset).min(BLOCK as u64) as usize;
        let buf = &mut bytes[..n];
        contents.fill(buf);
        a.write_all(buf)?;
        hashes[0].update(buf);
        let mut used = n;
        match c.case.as_str() {
            "boundary" | "fields" => {
                let len = if c.case == "fields" { 8 } else { 1 };
                for &point in points.range(offset..offset + n as u64) {
                    let at = (point - offset) as usize;
                    for byte in &mut buf[at..at + len] {
                        *byte ^= 255;
                    }
                    writeln!(edits, "{point}\t{len}\txor ff")?;
                }
            }
            "random1" => {
                // One independently selected offset per complete 100-byte stratum.
                while random_group + 100 <= c.size && random_pos < offset + n as u64 {
                    buf[(random_pos - offset) as usize] ^= 255;
                    writeln!(edits, "{random_pos}\t1\txor ff")?;
                    random_group += 100;
                    random_pos = random_group + next_word(&mut replacement_state) % 100;
                }
                if c.size < 100 && offset == 0 {
                    buf[0] ^= 255;
                    writeln!(edits, "0\t1\txor ff")?;
                }
            }
            "delete-record" => {
                let begin = (c.size / 2 / 64) * 64;
                let lo = begin.saturating_sub(offset).min(n as u64) as usize;
                let hi = (begin + 64).saturating_sub(offset).min(n as u64) as usize;
                if hi > lo {
                    writeln!(edits, "{}\t{}\tdelete", offset + lo as u64, hi - lo)?;
                    buf.copy_within(hi.., lo);
                    used -= hi - lo;
                }
            }
            "add-column" => {
                for (row, record) in buf.chunks(64).enumerate() {
                    let column = ((offset / 64 + row as u64) as u32).to_le_bytes();
                    b.write_all(record)?;
                    hashes[1].update(record);
                    b.write_all(&column)?;
                    hashes[1].update(&column);
                }
                writeln!(
                    edits,
                    "{offset}\t{n}\tappend uint32-le row index after each 64-byte record"
                )?;
                used = 0;
            }
            "sparse" => {
                let len = n.min(8);
                // Zeros consume no generator words, so draw the position separately.
                let word = if c.data == "zeros" {
                    next_word(&mut replacement_state)
                } else {
                    contents.state
                };
                let pos = (word % (n - len + 1) as u64) as usize;
                for byte in &mut buf[pos..pos + len] {
                    *byte ^= 255
                }
                writeln!(edits, "{}\t{len}\txor ff", offset + pos as u64)?;
            }
            "rewrite" => {
                for word in buf.chunks_mut(8) {
                    word.copy_from_slice(
                        &next_word(&mut replacement_state).to_le_bytes()[..word.len()],
                    )
                }
                writeln!(edits, "{offset}\t{n}\treplace splitmix64")?;
            }
            "truncate" => {
                let end = c.size * 3 / 4;
                used = end.saturating_sub(offset).min(n as u64) as usize;
                if used < n {
                    writeln!(edits, "{}\t{}\tdelete", offset + used as u64, n - used)?
                }
            }
            "contiguous" => {
                let begin = c.size / 2;
                let end = begin + (c.size / 10).max(1);
                let lo = begin.saturating_sub(offset).min(n as u64) as usize;
                let hi = end.saturating_sub(offset).min(n as u64) as usize;
                for b in &mut buf[lo..hi] {
                    *b ^= 255
                }
                if hi > lo {
                    writeln!(edits, "{}\t{}\txor ff", offset + lo as u64, hi - lo)?
                }
            }
            _ => {}
        }
        b.write_all(&buf[..used])?;
        hashes[1].update(&buf[..used]);
        offset += n as u64;
    }
    if c.case == "append" {
        let length = c.size.min(1 << 30);
        let mut remaining = length;
        while remaining > 0 {
            let n = remaining.min(BLOCK as u64) as usize;
            for word in bytes[..n].chunks_mut(8) {
                word.copy_from_slice(&next_word(&mut replacement_state).to_le_bytes()[..word.len()])
            }
            b.write_all(&bytes[..n])?;
            hashes[1].update(&bytes[..n]);
            remaining -= n as u64;
        }
        writeln!(edits, "{}\t{length}\tappend splitmix64", c.size)?;
    }
    a.flush()?;
    b.flush()?;
    edits.flush()?;
    Ok((
        hashes[0].finalize().to_hex().to_string(),
        hashes[1].finalize().to_hex().to_string(),
    ))
}
fn digest(p: &Path) -> Result<String> {
    let mut h = blake3::Hasher::new();
    std::io::copy(&mut File::open(p)?, &mut h)?;
    Ok(h.finalize().to_hex().to_string())
}
// Largest resident set seen for each subcommand since the last call to peak_memory.
/// MiB that every dvn process may use, which it is told and then held to.
static MEMORY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
fn check_memory(peaks: &BTreeMap<String, u64>, limit: Option<&u64>) -> Result<()> {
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
fn peak_memory() -> BTreeMap<String, u64> {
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
fn command(bin: &Path, cwd: &Path, args: &[&str]) -> Result<f64> {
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
fn allocated(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).ok()?.blocks().checked_mul(512)
}
#[cfg(windows)]
fn allocated(path: &Path) -> Option<u64> {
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
fn storage(dir: &Path) -> Result<(Value, Option<u64>)> {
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
fn run(
    dir: &Path,
    bin: &Path,
    c: &Config,
    threads: usize,
    iteration: u32,
    hashes: &(String, String),
) -> Result<Value> {
    let mut times = BTreeMap::new();
    macro_rules! measure {
        ($key:literal, $($arg:expr),+) => {
            times.insert($key, command(bin, dir, &[$($arg),+])?)
        };
    }
    let threads_arg = threads.to_string();
    measure!(
        "init",
        "init",
        "--profile",
        &c.profile,
        "--storage",
        &c.storage
    );
    measure!("add", "add", "--", "data");
    measure!(
        "initial_commit",
        "commit",
        "-a",
        "-m",
        "initial",
        "--threads",
        &threads_arg,
        "--device",
        &c.device
    );
    let initial = storage(&dir.join(".dvn"))?;
    fs::rename(dir.join("edited"), dir.join("data"))?;
    measure!("working_diff", "diff", "--bytes");
    measure!(
        "changed_commit",
        "commit",
        "-a",
        "-m",
        &c.case,
        "--threads",
        &threads_arg,
        "--device",
        &c.device
    );
    let changed = storage(&dir.join(".dvn"))?;
    measure!(
        "noop_commit",
        "commit",
        "-a",
        "-m",
        "identical",
        "--threads",
        &threads_arg,
        "--device",
        &c.device
    );
    if storage(&dir.join(".dvn"))? != changed {
        return Err("no-op changed repository lengths".into());
    }
    measure!("historical_diff", "diff", "--stat", "HEAD~1", "HEAD");
    fs::remove_file(dir.join("data"))?;
    for (rev, dest, h) in [
        ("HEAD~1", "export_original", &hashes.0),
        ("HEAD", "export_edited", &hashes.1),
    ] {
        times.insert(
            dest,
            command(bin, dir, &["checkout", rev, "--output", dest, "--", "data"])?,
        );
        if &digest(&dir.join(dest))? != h {
            return Err("export differs from fixture".into());
        }
        fs::remove_file(dir.join(dest))?;
    }
    measure!("checkout", "checkout", "--force", "HEAD");
    measure!("revert", "revert", "HEAD");
    if digest(&dir.join("data"))? != hashes.0 {
        return Err("revert differs from fixture".into());
    }
    measure!("verify", "fsck");
    measure!("gc", "gc");
    let peaks = peak_memory();
    check_memory(&peaks, MEMORY.get())?;
    Ok(
        json!({"schema_version":1,"case":c.case,"iteration":iteration,"seed":c.seed,"size":c.size,
        "os":env::consts::OS,"arch":env::consts::ARCH,"cache":"uncontrolled","profile":if c.profile=="cdc"{"gear-262144-v1"}else{"fixed-262144-v1"},"codec":c.storage,"threads":threads,"device":c.device,"correct":true,
        "binary_blake3":digest(bin)?,"compiler":String::from_utf8_lossy(&Command::new("rustc").arg("-V").output()?.stdout).trim(),
        "exit_status":0,"free_bytes_after":free_bytes(dir)?,"warmups":c.warmups,"runs":c.runs,
        "raw_blake3":hashes,"data":c.data,"peak_rss_bytes":peaks,"memory_limit_mib":MEMORY.get(),"elapsed_ms":times,"initial_apparent_bytes":initial.0,"changed_apparent_bytes":changed.0,
        "initial_file_allocated_bytes":initial.1,"changed_file_allocated_bytes":changed.1,"working_file_allocated_bytes":allocated(&dir.join("data"))}),
    )
}
fn report(p: &str) -> Result<()> {
    let mut groups = BTreeMap::<String, Vec<f64>>::new();
    for line in BufReader::new(File::open(p)?).lines() {
        let row: Value = serde_json::from_str(line?.trim_start_matches('\u{feff}'))?;
        if row["schema_version"] != 1 || row["correct"] != true {
            return Err("invalid or failed benchmark row".into());
        }
        if row["elapsed_ms"].is_null() {
            let group = format!(
                "{} {} {} {}{} {} B seed {} {}",
                row["case"],
                row["data"],
                row["profile"],
                row["policy"].as_str().unwrap_or_default(),
                row["target_kib"]
                    .as_u64()
                    .map(|n| format!("{n} KiB"))
                    .unwrap_or_default(),
                row["size"],
                row["seed"],
                row["os"]
            );
            for (name, value) in row.as_object().ok_or("invalid baseline row")? {
                if let Some(metric) = name.strip_suffix("_ms") {
                    groups
                        .entry(format!("{group} {metric}"))
                        .or_default()
                        .push(value.as_f64().ok_or("invalid milliseconds")?);
                }
            }
            continue;
        }
        let group = format!(
            "{} {} {} {} workers {} B seed {} {}/{}{}",
            row["case"],
            row["profile"],
            row["codec"],
            row["threads"],
            row["size"],
            row["seed"],
            row["os"],
            row["arch"],
            row["generations"]
                .as_u64()
                .map(|n| format!(" {n} generations"))
                .unwrap_or_default()
        );
        for (k, v) in row["elapsed_ms"]
            .as_object()
            .ok_or("missing command timings")?
        {
            groups
                .entry(format!("{group} {k}"))
                .or_default()
                .push(v.as_f64().ok_or("invalid milliseconds")?);
        }
    }
    println!("group and command\tn\tmedian_ms\tmin_ms\tmax_ms");
    for (k, mut v) in groups {
        v.sort_by(f64::total_cmp);
        let n = v.len();
        println!(
            "{k}\t{n}\t{:.3}\t{:.3}\t{:.3}",
            (v[(n - 1) / 2] + v[n / 2]) / 2.,
            v[0],
            v[n - 1]
        );
    }
    Ok(())
}
fn main() -> Result<()> {
    let (op, options) = match Cli::parse().op {
        Op::Report { input } => return report(&input),
        Op::Run(options) => ("run", options),
        Op::Generate(options) => ("generate", options),
        Op::Baseline(options) => ("baseline", options),
        Op::Sweep(options) => ("sweep", options),
        Op::Scan(options) => ("scan", options),
        Op::Clone(options) => ("clone", options),
        Op::Gpu(options) => ("gpu", options),
    };
    let op = Some(op);
    let c = config(options)?;
    if op == Some("gpu") {
        #[cfg(feature = "cuda")]
        return gpu::run(&c);
        #[cfg(not(feature = "cuda"))]
        return Err("build with --features cuda to time a device".into());
    }
    let bin = env::current_exe()?.with_file_name(format!("dvn{}", env::consts::EXE_SUFFIX));
    for &threads in &c.threads {
        // A scan repeats over one fixture. Other operations start afresh every time.
        let fixtures = if matches!(op, Some("scan" | "clone")) {
            1
        } else {
            c.warmups + c.runs
        };
        for i in 0..fixtures {
            let storage_budget = if op == Some("scan") {
                c.size / 2
            } else if matches!(op, Some("sweep" | "clone")) {
                // Raw storage keeps a full copy for every generation.
                c.size * u64::from(c.generations.div_ceil(7) + 1)
            } else if c.case == "history" {
                // Each changed byte range can intersect two maximum-sized chunks.
                c.size + c.size.min(2 << 20) * u64::from(c.generations)
            } else {
                c.size
            };
            let scratch = Scratch::create(storage_budget)?;
            let result: Result<()> = (|| {
                if trees::CASES.contains(&c.case.as_str()) && op == Some("run") {
                    let turn = i.saturating_sub(c.warmups) + 1;
                    let row = trees::run(&scratch.path, &bin, &c, threads, turn)?;
                    if i >= c.warmups {
                        println!("{row}")
                    }
                    return Ok(());
                }
                let hashes = fixture(&scratch.path, &c)?;
                if op == Some("sweep") {
                    return sweep::run(&scratch.path, &c);
                }
                if op == Some("scan") {
                    return cold::run(&scratch.path, &bin, &c, threads);
                }
                if op == Some("clone") {
                    return clones::run(&scratch.path, &bin, &c);
                }
                if op == Some("generate") {
                    println!(
                        "{}",
                        json!({"directory":scratch.path,"size":c.size,"seed":c.seed,"raw_blake3":hashes})
                    );
                    return Ok(());
                }
                let row = if op == Some("baseline") {
                    baseline::run(&scratch.path, &c, &hashes.0)?
                } else if c.case == "history" {
                    history::run(
                        &scratch.path,
                        &bin,
                        &c,
                        threads,
                        i.saturating_sub(c.warmups) + 1,
                        &hashes.0,
                    )?
                } else {
                    run(
                        &scratch.path,
                        &bin,
                        &c,
                        threads,
                        i.saturating_sub(c.warmups) + 1,
                        &hashes,
                    )?
                };
                if i >= c.warmups {
                    println!("{row}")
                }
                Ok(())
            })();
            if result.is_ok() && op == Some("generate") {
                return Ok(());
            }
            scratch.clean()?;
            result?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn memory_over_the_limit_fails_a_run() {
        let peaks = |bytes| BTreeMap::from([("add".into(), 1), ("commit".into(), bytes)]);
        assert!(check_memory(&peaks(32 << 20), Some(&32)).is_ok());
        let error = check_memory(&peaks((32 << 20) + 1), Some(&32)).unwrap_err();
        assert!(error.to_string().contains("commit"));
        assert!(check_memory(&peaks(u64::MAX), None).is_ok());
        // A system that reports nothing must not pass as one that kept the limit.
        assert!(check_memory(&BTreeMap::new(), Some(&32)).is_err());
    }
}
