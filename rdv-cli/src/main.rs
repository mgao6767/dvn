use anstream::AutoStream;
use clap::{Args, ColorChoice, CommandFactory, Parser, Subcommand, ValueEnum, error::ErrorKind};
use rdv_core::{Device, DiffOptions, Drive, Error, Limits, Profile, Repo, Result, diff_files};
use std::{
    env,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    time::Instant,
};
const NOTES: &str = "\
A revision is HEAD, HEAD~N or the first 8 or more digits of a commit ID.
Only file bytes and relative UTF-8 paths are versioned. Filesystem metadata, ACLs,
timestamps, alternate streams, hard-link topology, sparse layout and xattrs are excluded.
Close programs that write to tracked files before commit or checkout.
Deleted bytes remain in history. Keep a separate backup for device loss.";
const DIFF: &str = "\
In files of lines and in SAS and Stata files, diff shows the rows that differ as a table:
+++ added, --- removed, -> changed, with old->new in each cell that changed. Above the names
of the columns, ! marks a row that says which ones were added (+++), removed (---) or moved
(:). Columns that do not fit are left out as ..., those without changes first. Lines are
numbered from 1, or given by their byte if counting them would read more than 1 GiB. A
removed row has its place in the old version.

  rdv diff --files old.csv new.csv               two files on the disk
  rdv diff HEAD~3:prices.csv HEAD:prices_v2.csv  two files in the history

Rows are paired in the order of the files, so sort both in the same way first.";
const CHECKOUT: &str = "\
Checkout restores working files and what is tracked. HEAD stays at the latest commit, so
commit the restored files to make them the newest version. A tracked file that is missing
needs --force to come back in place.";

/// Version control for large data files on one machine
#[derive(Parser)]
#[command(name = "rdv", bin_name = "rdv", version, max_term_width = 100)]
#[command(after_long_help = NOTES)]
struct Cli {
    #[command(flatten)]
    limits: LimitArgs,
    #[command(subcommand)]
    command: Command,
}
// What every command that opens a repository takes. The variables RDV_THREADS, RDV_MEMORY
// and RDV_DRIVE set the same things, and options win over them.
#[derive(Args)]
struct LimitArgs {
    /// Worker threads, 1 to 256 [default: one per processor] [env: RDV_THREADS]
    #[arg(long, global = true, value_name = "N", help_heading = "Limits")]
    threads: Option<usize>,
    /// Memory for buffers and caches, such as 64MiB or 2GiB [env: RDV_MEMORY]
    #[arg(long, global = true, value_name = "SIZE", value_parser = mebibytes)]
    #[arg(help_heading = "Limits")]
    memory: Option<usize>,
    /// What kind of drive holds the repository [default: auto] [env: RDV_DRIVE]
    #[arg(
        long,
        global = true,
        value_enum,
        value_name = "KIND",
        help_heading = "Limits"
    )]
    drive: Option<DriveKind>,
}
#[derive(Clone, Copy, ValueEnum)]
enum DriveKind {
    Auto,
    Ssd,
    Hdd,
}
#[derive(Clone, Copy, ValueEnum)]
enum Chunks {
    /// Blocks of one size, for faster first commits of aligned data
    Fixed,
    /// Chunks that end where the content says, so inserted bytes move no later chunk
    Cdc,
}
#[derive(Clone, Copy, ValueEnum)]
enum Storage {
    /// Compressed chunks, and changed chunks as differences from older ones
    Compact,
    /// Every chunk as it is
    Raw,
}
#[derive(Clone, Copy, ValueEnum)]
enum Hasher {
    /// The same as cpu: measured CUDA hashing did not speed commits up
    Auto,
    Cpu,
    Cuda,
}
#[derive(Subcommand)]
enum Command {
    /// Start a repository in the current folder
    Init {
        /// How files are cut into chunks
        #[arg(long, value_enum, default_value = "cdc")]
        profile: Chunks,
        /// How chunks are stored
        #[arg(long, value_enum, default_value = "compact")]
        storage: Storage,
    },
    /// Track files
    Add {
        /// Files to track. Put -- before a name that starts with a dash
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<String>,
    },
    /// Stop tracking files. The files and their history stay
    Rm {
        /// Says that the working files stay. rdv never deletes them, so it is required
        #[arg(long, required = true)]
        cached: bool,
        /// Files to stop tracking
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<String>,
    },
    /// Show what changed since the last commit
    Status {
        /// Read every tracked file instead of trusting its size and time
        #[arg(long)]
        exact: bool,
    },
    /// Record the current contents of the tracked files
    Commit {
        /// What this version is, for the log
        #[arg(short, long, allow_hyphen_values = true)]
        message: String,
        /// Where chunk IDs are computed
        #[arg(long, value_enum, default_value = "auto")]
        device: Hasher,
    },
    /// List the commits
    Log,
    /// Show what differs between the working files and HEAD, two commits, or any two files
    #[command(after_long_help = DIFF)]
    Diff(DiffArgs),
    /// Restore working files from a commit, or export one file with --output
    #[command(after_long_help = CHECKOUT)]
    Checkout {
        /// Discard pending changes to the files that are restored
        #[arg(long)]
        force: bool,
        /// Write the one PATH as it was in REV to this new file, and change nothing else
        #[arg(long, value_name = "DEST")]
        output: Option<PathBuf>,
        /// The commit to take the files from
        rev: String,
        /// Only these files [default: every tracked file]
        #[arg(last = true, value_name = "PATH")]
        paths: Vec<String>,
    },
    /// Undo the latest commit with a new commit
    Revert {
        /// The commit to undo. Only HEAD can be undone
        #[arg(value_name = "HEAD")]
        rev: String,
    },
    /// Check every stored byte
    Verify,
    /// Finish or undo a checkout that was interrupted
    Recover,
    /// Remove what is no longer needed
    Gc {
        /// Only say what would be removed
        #[arg(long)]
        dry_run: bool,
    },
}
#[derive(Args)]
struct DiffArgs {
    /// Count the rows before each row shown, however much of the file that reads
    #[arg(long)]
    numbers: bool,
    /// Rows to show for each file [default: 100]
    #[arg(long, value_name = "N")]
    limit: Option<usize>,
    /// Characters in a line of the table [default: as wide as the terminal, else 120]
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u16).range(40..=10_000))]
    width: Option<u16>,
    /// When to colour the table. A pipe and NO_COLOR turn auto off
    #[arg(long, value_enum, default_value = "auto", value_name = "WHEN")]
    color: ColorChoice,
    /// One line for each file, without reading content
    #[arg(long)]
    stat: bool,
    /// The changed regions of each file
    #[arg(long)]
    regions: bool,
    /// Byte edits within changed regions, and how many bytes differ at the same offset
    #[arg(long)]
    bytes: bool,
    /// Machine-readable output
    #[arg(long)]
    json: bool,
    /// Exit with 1 if anything differs
    #[arg(long)]
    exit_code: bool,
    /// Compare these two files on the disk instead. This needs no repository
    #[arg(long, num_args = 2, value_names = ["OLD", "NEW"], conflicts_with_all = ["revs", "paths"])]
    files: Option<Vec<PathBuf>>,
    /// Two commits to compare, or two files in commits, each as REV:PATH [default: the
    /// working files against HEAD]
    #[arg(value_name = "REV")]
    revs: Vec<String>,
    /// Only these files
    #[arg(last = true, value_name = "PATH")]
    paths: Vec<String>,
}
impl DiffArgs {
    /// Run a comparison with these options, and return the exit code.
    fn show(
        &self,
        compare: impl FnOnce(&DiffOptions, &mut dyn Write) -> Result<bool>,
    ) -> Result<i32> {
        let mut opts = DiffOptions {
            stat: self.stat,
            regions: self.regions,
            bytes: self.bytes,
            json: self.json,
            numbers: self.numbers,
            ..DiffOptions::default()
        };
        if let Some(limit) = self.limit {
            opts.limit = limit
        }
        opts.width = self.width.map_or_else(terminal, usize::from);
        let choice = match self.color {
            ColorChoice::Auto => anstream::ColorChoice::Auto,
            ColorChoice::Always => anstream::ColorChoice::Always,
            ColorChoice::Never => anstream::ColorChoice::Never,
        };
        let painted = AutoStream::new(io::stdout(), choice);
        opts.color = opts.plain() && painted.current_choice() != anstream::ColorChoice::Never;
        // Without colour nothing stands between rdv and the output.
        let different = match opts.color {
            true => compare(&opts, &mut painted.lock())?,
            false => compare(&opts, &mut io::stdout().lock())?,
        };
        Ok(i32::from(self.exit_code && different))
    }
}
/// Ends with a usage error of checkout, for what the parser cannot know.
fn usage(message: &str) -> ! {
    let mut all = Cli::command();
    all.build();
    let checkout = all.find_subcommand_mut("checkout");
    let checkout = checkout.expect("checkout is a command");
    checkout.error(ErrorKind::ValueValidation, message).exit()
}
/// The limits from the options, or else from the environment.
fn limits(args: &LimitArgs) -> Result<Limits> {
    let var = |name: &'static str| match env::var(name) {
        Ok(text) if !text.is_empty() => Ok(Some((name, text))),
        Err(env::VarError::NotUnicode(_)) => Err(Error::invalid(format!("{name} is not Unicode"))),
        _ => Ok(None),
    };
    let (threads, memory, drive) = (var("RDV_THREADS")?, var("RDV_MEMORY")?, var("RDV_DRIVE")?);
    let wrong = |(name, text): &(&str, String)| Error::invalid(format!("bad {name}: {text}"));
    let threads = match (args.threads, threads) {
        (Some(n), _) => Some(n),
        (None, Some(set)) => Some(set.1.parse().map_err(|_| wrong(&set))?),
        (None, None) => None,
    };
    let memory = match (args.memory, memory) {
        (Some(mib), _) => Some(mib),
        (None, Some(set)) => Some(mebibytes(&set.1).map_err(|_| wrong(&set))?),
        (None, None) => None,
    };
    let drive = match (args.drive, drive) {
        (Some(kind), _) => Some(kind),
        (None, Some(set)) => Some(DriveKind::from_str(&set.1, false).map_err(|_| wrong(&set))?),
        (None, None) => None,
    };
    let mut limits = threads.map_or_else(Limits::default, Limits::with_threads);
    if let Some(mib) = memory {
        limits.memory_mib = mib
    }
    if let Some(kind) = drive {
        limits.drive = match kind {
            DriveKind::Auto => Drive::Auto,
            DriveKind::Ssd => Drive::Ssd,
            DriveKind::Hdd => Drive::Hdd,
        }
    }
    Ok(limits)
}
fn mebibytes(text: &str) -> std::result::Result<usize, String> {
    let (number, unit) = match text.strip_suffix("GiB") {
        Some(number) => (number, 1024),
        None => (text.strip_suffix("MiB").unwrap_or(text), 1),
    };
    let number = number.trim().parse::<usize>().ok();
    number
        .and_then(|n| n.checked_mul(unit))
        .ok_or_else(|| "a number of MiB, or a number followed by MiB or GiB".into())
}
/// How many characters a line of the output has room for.
fn terminal() -> usize {
    match terminal_size::terminal_size_of(io::stdout()) {
        Some((width, _)) => width.0.into(),
        None => DiffOptions::default().width,
    }
}
fn paths(repo: &Repo, cwd: &Path, raw: &[String]) -> Result<Vec<String>> {
    raw.iter().map(|s| repo.path(cwd, s)).collect()
}
fn execute() -> Result<i32> {
    if env::args_os().len() < 2 {
        Cli::command().print_long_help()?;
        return Ok(0);
    }
    let cli = Cli::parse();
    let limits = limits(&cli.limits)?;
    let cwd = env::current_dir()?;
    let start = Instant::now();
    let command = cli.command;
    if let Command::Init { profile, storage } = command {
        let profile = match profile {
            Chunks::Fixed => Profile::Fixed,
            Chunks::Cdc => Profile::Gear,
        };
        Repo::init_with_storage(&cwd, profile, matches!(storage, Storage::Compact))?;
        println!("initialised {}", cwd.display());
        return Ok(0);
    }
    if let Command::Checkout { paths, .. } = &command {
        // A list of paths that turned out empty must not restore everything.
        if paths.is_empty() && env::args_os().any(|arg| arg == "--") {
            usage("no path follows --")
        }
    }
    let writer = match &command {
        // Export only reads the repository, so it works beside an unresolved checkout.
        Command::Checkout { output, .. } => output.is_none(),
        Command::Gc { dry_run, .. } => !dry_run,
        Command::Status { .. } | Command::Log | Command::Diff(_) | Command::Verify => false,
        _ => true,
    };
    // Two names of files without --files are a likely slip.
    let mut slip = false;
    if let Command::Diff(args) = &command {
        if let Some([old, new]) = args.files.as_deref() {
            return args.show(|opts, out| diff_files(old, new, limits, opts, out));
        }
        slip = args.revs.len() == 2 && args.revs.iter().all(|name| cwd.join(name).is_file());
    }
    let hint = |e: Error| match slip && e.code == 2 {
        true => Error::invalid(format!(
            "{e}. To compare two files, use diff --files OLD NEW"
        )),
        false => e,
    };
    let mut repo = Repo::open_with(&cwd, writer, limits).map_err(hint)?;
    if let Some(warning) = repo.warning() {
        eprintln!("rdv: warning: {warning}");
    }
    let output = match command {
        Command::Init { .. } => unreachable!(),
        Command::Add { paths: raw } => {
            repo.track(&paths(&repo, &cwd, &raw)?, true)?;
            String::new()
        }
        Command::Rm { paths: raw, .. } => {
            repo.track(&paths(&repo, &cwd, &raw)?, false)?;
            String::new()
        }
        Command::Status { exact } => repo.status(exact)?,
        Command::Commit { message, device } => {
            repo.set_device(match device {
                Hasher::Auto | Hasher::Cpu => Device::Cpu,
                Hasher::Cuda => Device::Cuda {
                    required: true,
                    batch_mib: 64,
                },
            });
            let interactive = io::stderr().is_terminal();
            let mut last = start;
            format!(
                "{} ({:.3}s)",
                repo.commit_with_progress(&message, limits.threads, limits.memory_mib, |p| {
                    if interactive && last.elapsed().as_secs() >= 1 {
                        let _ = writeln!(
                            io::stderr().lock(),
                            "{} MiB scanned, {} MiB encoded — {}",
                            p.logical_bytes >> 20,
                            p.new_payload_bytes >> 20,
                            p.path
                        );
                        last = Instant::now();
                    }
                    std::ops::ControlFlow::Continue(())
                })?,
                start.elapsed().as_secs_f64()
            )
        }
        Command::Log => repo.log()?,
        Command::Revert { rev } => {
            repo.revert(&rev)?;
            "reverted HEAD".into()
        }
        Command::Verify => repo.verify()?,
        Command::Recover => "recovery complete".into(),
        Command::Gc { dry_run } => repo.gc(dry_run)?,
        Command::Diff(args) => {
            let paths = paths(&repo, &cwd, &args.paths)?;
            let named = |text: &str| match text.split_once(':') {
                Some((rev, path)) => Ok((rev.to_string(), repo.path(&cwd, path)?)),
                None => Err(Error::invalid(format!("expected REV:PATH, not {text}"))),
            };
            let pair = match &args.revs[..] {
                [old, new] if old.contains(':') || new.contains(':') => {
                    if !paths.is_empty() {
                        return Err(Error::invalid("REV:PATH already names the file"));
                    }
                    Some((named(old)?, named(new)?))
                }
                _ => None,
            };
            return args.show(|opts, out| match &pair {
                Some((old, new)) => {
                    repo.diff_between((&old.0, &old.1), (&new.0, &new.1), opts, out)
                }
                None => repo.diff(&args.revs, &paths, opts, out).map_err(hint),
            });
        }
        Command::Checkout {
            force,
            output,
            rev,
            paths: raw,
        } => {
            let selected = paths(&repo, &cwd, &raw)?;
            if let Some(dest) = output {
                if selected.len() != 1 || force {
                    usage("--output takes one path after -- and no --force")
                }
                repo.export(&rev, &selected[0], &dest)?
            } else {
                repo.checkout(&rev, &selected, force)?
            }
            String::new()
        }
    };
    if !output.is_empty() {
        let mut out = io::stdout().lock();
        out.write_all(output.as_bytes())?;
        if !output.ends_with('\n') {
            writeln!(out)?
        }
    }
    Ok(0)
}
fn main() {
    let code = match execute() {
        Ok(n) => n,
        Err(e) => {
            eprintln!("rdv: {e}");
            e.code
        }
    };
    std::process::exit(code)
}
