//! All data generation and independent validation are outside command timings.

mod baseline;
mod clones;
mod cold;
mod fixture;
#[cfg(feature = "cuda")]
mod gpu;
mod history;
mod process;
mod sweep;
mod trees;

use clap::{Args, Parser, Subcommand};
use fixture::{digest, fixture, next_word};
use process::{MEMORY, allocated, check_memory, command, peak_memory, storage};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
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
