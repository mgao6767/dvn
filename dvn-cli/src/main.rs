mod answer;
mod git;
mod synced;
mod web;
use anstream::AutoStream;
use clap::{Args, ColorChoice, CommandFactory, Parser, Subcommand, ValueEnum, error::ErrorKind};
use dvn_core::{
    Change, Device, DiffOptions, Drive, Error, Limits, Lock, Outcome, Paint, Profile, Repo, Result,
    ShowOptions, Tone, check_lock, diff_files, json, show_file,
};
use std::{
    env,
    io::{self, BufWriter, IsTerminal, Write},
    path::{Path, PathBuf},
    time::Instant,
};
const EXAMPLES: &str = "\
Examples:
  dvn show loans.dta                       columns and first rows of a table
  dvn init && dvn add . && dvn commit -m \"first version\"
  dvn diff --limit 0                       how much changed since the last commit
  dvn diff --changes 101:200               part of a long list of changes
  dvn diff HEAD~1 HEAD --json              every change, for a program";
const NOTES: &str = "\
Every command answers on stdout and says what it left out. With --json it writes one object
to a line and ends with one of the type \"end\". Errors go to stderr with a name in brackets
and what can be done. Exit codes: 0 done, 1 differences (diff --exit-code), 2 wrong usage,
3 conflict, 4 damaged data, 5 input, output or unsupported.

A revision is HEAD, a tag, the first 8 or more digits of a commit ID, or HEAD~N or TAG~N for
the Nth commit before it. After \"dvn git on\", git:REV is the data that belongs to a commit of
Git, such as git:main. data:ID is the newest commit with the data that \"dvn log\" shows this
ID for, by its first 8 or more digits.
Only file bytes and relative UTF-8 paths are versioned. Filesystem metadata, ACLs,
timestamps, alternate streams, hard-link topology, sparse layout and xattrs are excluded.
Close programs that write to tracked files before commit or checkout.
Deleted bytes remain in history. Keep a separate backup for device loss.";
const DIFF: &str = "\
In files of lines and in SAS, Stata, R and Parquet files, diff shows the rows that differ
as a table: +++ added, --- removed, -> changed, with old->new in each cell that changed.
Above the names of the columns, ! marks a row that says which ones were added (+++),
removed (---) or moved (:). Columns that do not fit are left out as ..., those without
changes first. Lines are numbered from 1, or given by their byte if counting them would
read more than 1 GiB. A removed row has its place in the old version.

Every change has a number, in the column #, which stays the same whatever else is asked for:

  dvn diff --limit 0                      exact counts, and the columns that changed
  dvn diff --changes 101:200              the next page
  dvn diff --changes 257 --full           one change, with nothing shortened
  dvn diff --only removed                 one kind of change
  dvn diff --changed-in rate              only rows in which this column changed
  dvn diff --columns loan,rate            only these columns
  dvn diff --json > changes.jsonl         all of it, exactly, for a program

Rows are paired in the order of the files. These options say what else belongs together:

  dvn diff --key loan,year                pair rows by their values in these columns
  dvn diff --rename rate int_rate         a column that has another name now
  dvn diff --tolerance 0.001              numbers this close to each other are equal
  dvn diff --sheet Notes                  another sheet of an Excel workbook than the first

A name in a list that holds a comma goes between double quotes, as in a CSV file, and its
number does as well: --columns 'loan,\"rate, adjusted\"' or --columns 1,4.

  dvn diff --files old.csv new.csv               two files on the disk
  dvn diff HEAD~3:prices.csv HEAD:prices_v2.csv  two files in the history
  dvn diff git:main                              the data of a commit of Git";
const CHECKOUT: &str = "\
Checkout restores working files and what is tracked. HEAD stays at the latest commit, so
commit the restored files to make them the newest version. A tracked file that is missing
needs --force to come back in place.

With --lock, the files are those that dvn.lock names, which Git keeps beside the code. A file
is replaced without --force if a commit has what it holds now. If the data of the lock is not
here yet, --from takes it from a bundle first, also from one at a web address:

  dvn checkout --lock --from https://example.org/data.dvnb";
const GIT: &str = "\
Git keeps the small file dvn.lock, which names the data by its content, and dvn keeps the
data. Then every commit of Git says which data belongs to it:

  dvn git on                        once in each clone
  dvn add data                      so that dvn keeps the folder, and Git leaves it out
  dvn commit -m \"add 2024\"         stores the data and writes dvn.lock
  git add -A
  git commit -m \"add 2024\"         records the code and dvn.lock
  git switch robustness             the data follows, if nothing gets lost
  git diff main                     shows rows and columns
  dvn diff git:v1                   what changed in the data since the Git tag v1
  dvn status --lock                 whether the files are those of dvn.lock";
const SHOW: &str = "\
Shows CSV and other text, SAS, Stata, R, Parquet and Excel files, from the disk or from history:

  dvn show loans.dta
  dvn show HEAD~3:loans.sas7bdat --rows 501:520 --columns loan,rate
  dvn show book.xlsx --sheet Notes

In files of text, rows are lines, and line 1 often holds the names of the columns.";

const BUNDLE: &str = "\
A bundle holds versions with all of their content, for a repository elsewhere:

  dvn bundle --output data.dvnb                 every commit
  dvn bundle git:main --output data.dvnb        the data of a commit of Git
  dvn bundle --since git:v1 --output new.dvnb   what came after, for whoever has v1
  dvn import data.dvnb                          there: add the versions to the commits
  dvn import https://example.org/data.dvnb      the same for a bundle on the web

The versions keep their author and their time. The file is not encrypted.";
const REMOTE: &str = "\
A remote is a folder that several repositories can reach: on a shared drive, or one that a
service such as Dropbox or OneDrive copies between machines.

  dvn remote add shared D:\\Dropbox\\project-data
  dvn push                          send the commits that it does not have
  dvn fetch                         take the versions that are not here

Nothing in the folder is ever written again, so two people can push at the same time. It
holds the data in full and not encrypted: whoever can read the folder can read the data.
Keep the repository itself out of a folder that a service copies.";

/// Version control for large data files
#[derive(Parser)]
#[command(name = "dvn", bin_name = "dvn", version, max_term_width = 100)]
#[command(before_long_help = EXAMPLES, after_long_help = NOTES)]
struct Cli {
    /// One object of JSON to a line, for programs. The last one has the type "end"
    #[arg(long, global = true)]
    json: bool,
    /// When to colour text. A pipe and NO_COLOR turn auto off
    #[arg(
        long,
        global = true,
        value_enum,
        default_value = "auto",
        value_name = "WHEN"
    )]
    color: ColorChoice,
    #[command(flatten)]
    limits: LimitArgs,
    #[command(subcommand)]
    command: Command,
}
// What every command that opens a repository takes. The variables DVN_THREADS, DVN_MEMORY
// and DVN_DRIVE set the same things, and options win over them.
#[derive(Args)]
struct LimitArgs {
    /// Worker threads, 1 to 256 [default: one per processor] [env: DVN_THREADS]
    #[arg(long, global = true, value_name = "N", help_heading = "Limits")]
    threads: Option<usize>,
    /// Memory for buffers and caches, such as 64MiB or 2GiB [env: DVN_MEMORY]
    #[arg(long, global = true, value_name = "SIZE", value_parser = mebibytes)]
    #[arg(help_heading = "Limits")]
    memory: Option<usize>,
    /// What kind of drive holds the repository [default: auto] [env: DVN_DRIVE]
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
    /// Track files, or all files in a folder
    Add {
        /// Files and folders to track. Put -- before a name that starts with a dash
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<String>,
    },
    /// Stop tracking files. The files and their history stay
    Rm {
        /// Says that the working files stay. dvn never deletes them, so it is required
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
        /// How many files to list [default: 100]
        #[arg(long, value_name = "N")]
        limit: Option<u64>,
        /// Compare with dvn.lock file by file. This needs no repository
        #[arg(long)]
        lock: bool,
        /// Exit with 1 if a file is not as the lock says
        #[arg(long, requires = "lock")]
        exit_code: bool,
    },
    /// Record the current contents of the tracked files
    Commit {
        /// What this version is, for the log
        #[arg(short, long, allow_hyphen_values = true)]
        message: String,
        /// Where chunk IDs are computed
        #[arg(long, value_enum, default_value = "auto")]
        device: Hasher,
        /// Only these files. The others stay as they were in the last commit
        #[arg(last = true, value_name = "PATH")]
        paths: Vec<String>,
    },
    /// List the commits, the newest first
    Log {
        /// How many commits to list [default: 20, and all with --json]
        #[arg(long, value_name = "N")]
        limit: Option<u64>,
        /// Only commits that changed one of these files
        #[arg(last = true, value_name = "PATH")]
        paths: Vec<String>,
    },
    /// Show the columns and some rows of a file, from the disk or from a commit
    #[command(after_long_help = SHOW)]
    Show(ShowArgs),
    /// Show what differs between the working files and a commit, two commits, or any two files
    #[command(after_long_help = DIFF)]
    Diff(DiffArgs),
    /// Restore working files from a commit, or export files with --output and --into
    #[command(after_long_help = CHECKOUT)]
    Checkout {
        /// Discard pending changes to the files that are restored
        #[arg(long)]
        force: bool,
        /// Write the one PATH as it was in REV to this new file, or to stdout if it is -, and
        /// change nothing else
        #[arg(long, value_name = "DEST")]
        output: Option<PathBuf>,
        /// Write the files as they were in REV into this folder, each at its path, and change
        /// nothing else: every file of REV, or the PATHs. No file there is replaced
        #[arg(long, value_name = "FOLDER", conflicts_with_all = ["output", "force"])]
        into: Option<PathBuf>,
        /// Take the files that dvn.lock names
        #[arg(long, conflicts_with_all = ["rev", "output", "into"])]
        lock: bool,
        /// With --lock: first take the versions of this bundle, a file or a web address
        #[arg(long, value_name = "FILE|URL")]
        from: Option<PathBuf>,
        /// The commit to take the files from
        #[arg(required_unless_present = "lock")]
        rev: Option<String>,
        /// Only these files [default: every tracked file]
        #[arg(last = true, value_name = "PATH")]
        paths: Vec<String>,
    },
    /// List the names of commits, or give one a name
    Tag {
        /// Delete this tag. The commit stays
        #[arg(long, value_name = "NAME", conflicts_with_all = ["name", "rev"])]
        delete: Option<String>,
        /// The new tag. Without it, all tags are listed
        name: Option<String>,
        /// The commit that it names [default: HEAD, or with dvn.lock the commit that has its files]
        rev: Option<String>,
    },
    /// Connect with the Git repository around this one, so that code and data stay together
    #[command(after_long_help = GIT)]
    Git {
        #[command(subcommand)]
        command: GitCommand,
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
    /// Write versions into one file, which `dvn import` takes in elsewhere
    #[command(after_long_help = BUNDLE)]
    Bundle {
        /// The new file
        #[arg(long, value_name = "FILE")]
        output: PathBuf,
        /// Leave out what this version has, and without REV the commits up to it
        #[arg(long, value_name = "REV")]
        since: Option<String>,
        /// The versions [default: every commit]
        #[arg(value_name = "REV")]
        revs: Vec<String>,
    },
    /// Add the versions of a bundle to the commits
    Import {
        /// A file that `dvn bundle` wrote, or the web address of one
        #[arg(value_name = "FILE|URL")]
        file: PathBuf,
    },
    /// List the folders that versions are sent to and taken from, or name one
    #[command(after_long_help = REMOTE)]
    Remote {
        #[command(subcommand)]
        command: Option<RemoteCommand>,
    },
    /// Send to a remote the commits that it does not have
    Push {
        /// The remote [default: the only one]
        #[arg(value_name = "NAME")]
        remote: Option<String>,
    },
    /// Take from a remote the versions that are not here
    Fetch {
        /// The remote [default: the only one]
        #[arg(value_name = "NAME")]
        remote: Option<String>,
    },
    /// Take old versions of files out of the history for good
    #[command(
        long_about = "Take out of the history every version of these files that the last commit does not hold.\n\nThis is for data that must be destroyed: a licence that ended, or a person who asked to be removed. Commit the file as it should stay, or take it out with `dvn rm --cached` and commit, and then forget the rest. The commits keep their IDs and the names and sizes of what was there. The content cannot come back.\n\nWithout --force this only lists what would be forgotten. The working files are never touched."
    )]
    Forget {
        /// Do it. Without this, only say what would be forgotten
        #[arg(long)]
        force: bool,
        /// Take out of this remote as well all that was forgotten here. Nobody may push to
        /// it meanwhile. Machines that its folder is copied to still have the content
        #[arg(long, value_name = "NAME")]
        remote: Option<String>,
        /// Files and folders whose old versions go
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<String>,
    },
}
#[derive(Subcommand)]
enum RemoteCommand {
    /// Give a folder a name. It is made if it is not there
    Add {
        /// Letters, digits, - and _
        name: String,
        /// A folder outside the repository that the others can reach as well
        folder: PathBuf,
    },
    /// Take a name away. The folder stays as it is
    Rm { name: String },
}
#[derive(Subcommand)]
enum GitCommand {
    /// Write dvn.lock and let this clone of the Git repository use it
    On {
        /// Keep the ID of each table in dvn.lock, so that `status --lock` knows a file that
        /// was saved again with the same columns and values. It stays on for everybody
        /// who has the lock
        #[arg(long)]
        table_ids: bool,
        /// Keep them no longer
        #[arg(long, conflicts_with = "table_ids")]
        no_table_ids: bool,
    },
    /// Take the hooks and the settings back. dvn.lock and .gitignore stay
    Off,
    /// What Git runs for its hooks
    #[command(hide = true)]
    Hook {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// What Git runs to merge two versions of a lock
    #[command(hide = true)]
    MergeDriver { files: Vec<PathBuf> },
    /// What Git runs to show how a lock changed
    #[command(hide = true)]
    DiffDriver {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}
#[derive(Args)]
struct DiffArgs {
    /// Count the rows before each row shown, however much of the file that reads
    #[arg(long)]
    numbers: bool,
    /// Changes to show for each file. 0 gives only the counts [default: 100, and all of them
    /// with --json or a range that has an end]
    #[arg(long, value_name = "N")]
    limit: Option<u64>,
    /// Changes to show by their numbers, such as 101:200, 101: or 257
    #[arg(long, value_name = "A:B", value_parser = range)]
    changes: Option<(u64, u64)>,
    /// Only this kind of change
    #[arg(long, value_enum, value_name = "KIND")]
    only: Option<Only>,
    /// Only rows that changed in one of these columns, given by name or number
    #[arg(long, value_name = "COLUMNS")]
    changed_in: Vec<Names>,
    /// Only these columns, given by name or number
    #[arg(long, value_name = "COLUMNS")]
    columns: Vec<Names>,
    /// Pair rows by the values of these columns, wherever they stand. Together they must tell
    /// all rows of a version apart
    #[arg(long, value_name = "COLUMNS")]
    key: Vec<Names>,
    /// Take values of the key for the same if they are the same number, as 7, 007 and 7.0
    #[arg(long, requires = "key")]
    key_numbers: bool,
    /// Compare a column with one of another name in the new version. Give each name on its
    /// own, or its number, and repeat this for more columns
    #[arg(long, num_args = 2, value_names = ["OLD", "NEW"])]
    rename: Vec<String>,
    /// Take two numbers for equal if they differ by no more than this
    #[arg(long, value_name = "NUMBER", allow_negative_numbers = true, value_parser = tolerance)]
    tolerance: Option<f64>,
    /// The sheet of an Excel workbook to compare [default: the first one]
    #[arg(long, value_name = "NAME")]
    sheet: Option<String>,
    /// One line for each column of a change, with nothing shortened
    #[arg(long)]
    full: bool,
    /// Characters in a line of the table [default: as wide as the terminal, else 120]
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u16).range(40..=10_000))]
    width: Option<u16>,
    /// One line for each file, without reading content
    #[arg(long)]
    stat: bool,
    /// The changed regions of each file
    #[arg(long)]
    regions: bool,
    /// Byte edits within changed regions, and how many bytes differ at the same offset
    #[arg(long)]
    bytes: bool,
    /// Exit with 1 if anything differs
    #[arg(long)]
    exit_code: bool,
    /// Compare these two files on the disk instead. This needs no repository
    #[arg(long, num_args = 2, value_names = ["OLD", "NEW"], conflicts_with_all = ["revs", "paths"])]
    files: Option<Vec<PathBuf>>,
    /// Compare the data that two versions of dvn.lock name. /dev/null stands for no data
    #[arg(long, num_args = 2, value_names = ["OLD", "NEW"], conflicts_with_all = ["revs", "files"])]
    lock: Option<Vec<PathBuf>>,
    /// Two commits to compare, one to compare the working files with, or two files in commits,
    /// each as REV:PATH [default: HEAD]
    #[arg(value_name = "REV")]
    revs: Vec<String>,
    /// Only these files
    #[arg(last = true, value_name = "PATH")]
    paths: Vec<String>,
}
#[derive(Clone, Copy, ValueEnum)]
enum Only {
    Added,
    Removed,
    Changed,
}
#[derive(Args)]
struct ShowArgs {
    /// A file on the disk, or REV:PATH for one in a commit
    #[arg(value_name = "FILE")]
    file: String,
    /// Rows to show by their numbers, such as 501:520, 501: or 7
    #[arg(long, value_name = "A:B", value_parser = range)]
    rows: Option<(u64, u64)>,
    /// How many rows to show. 0 gives only the columns [default: 20, and all of them with
    /// --json or a range that has an end]
    #[arg(long, value_name = "N")]
    limit: Option<u64>,
    /// Only these columns, given by name or number
    #[arg(long, value_name = "COLUMNS")]
    columns: Vec<Names>,
    /// The sheet of an Excel workbook to show [default: the first one]
    #[arg(long, value_name = "NAME")]
    sheet: Option<String>,
    /// One line for each column of a row, with nothing shortened
    #[arg(long)]
    full: bool,
    /// No rows but the ID of the table: the same for the same columns and values, in any
    /// order of rows and columns and in any format
    #[arg(long, conflicts_with_all = ["rows", "limit", "columns", "full"])]
    table_id: bool,
    /// Characters in a line of the table [default: as wide as the terminal, else 120]
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u16).range(40..=10_000))]
    width: Option<u16>,
}
/// Names of columns with commas between them.
#[derive(Clone)]
struct Names(Vec<String>);
impl std::str::FromStr for Names {
    type Err = String;
    fn from_str(text: &str) -> std::result::Result<Self, String> {
        dvn_core::split_names(text).map(Self)
    }
}
fn flat(lists: Vec<Names>) -> Vec<String> {
    lists.into_iter().flat_map(|names| names.0).collect()
}
fn tolerance(text: &str) -> std::result::Result<f64, String> {
    let number = text.parse().ok();
    let number = number.filter(|v: &f64| v.is_finite() && *v >= 0.0);
    number.ok_or_else(|| "a number from 0 on, such as 0.001 or 1e-6".into())
}
/// A range of numbers from 1, of which the end may be left out, or one number.
fn range(text: &str) -> std::result::Result<(u64, u64), String> {
    let number = |text: &str| text.parse::<u64>().ok().filter(|&n| n != 0);
    let found = match text.split_once(':') {
        None => number(text).map(|n| (n, n)),
        Some((from, "")) => number(from).map(|n| (n, u64::MAX)),
        Some((from, to)) => number(from).zip(number(to)).filter(|(a, b)| a <= b),
    };
    found.ok_or_else(|| "a range from 1 on, such as 101:200, 101: or 257".into())
}
/// Whether text is coloured from here on, which `auto` leaves to where it goes.
fn colour(choice: ColorChoice) {
    match choice {
        ColorChoice::Auto => anstream::ColorChoice::Auto,
        ColorChoice::Always => anstream::ColorChoice::Always,
        ColorChoice::Never => anstream::ColorChoice::Never,
    }
    .write_global()
}
/// Write lines for a person to stderr.
fn tell(text: impl FnOnce(Paint) -> String) {
    match AutoStream::choice(&io::stderr()) {
        anstream::ColorChoice::Never => eprint!("{}", text(Paint(false))),
        _ => anstream::eprint!("{}", text(Paint(true))),
    }
}
/// Write an answer to stdout. Without `paint` it is never coloured.
fn answer<R>(
    choice: anstream::ColorChoice,
    paint: bool,
    write: impl FnOnce(bool, &mut dyn Write) -> Result<R>,
) -> Result<R> {
    let painted = AutoStream::new(io::stdout(), choice);
    let color = paint && painted.current_choice() != anstream::ColorChoice::Never;
    // Without colour nothing stands between dvn and the output.
    let mut out: BufWriter<Box<dyn Write>> = BufWriter::with_capacity(
        64 << 10,
        match color {
            true => Box::new(painted.lock()),
            false => Box::new(io::stdout().lock()),
        },
    );
    let done = write(color, &mut out);
    // What was found before an error is part of the answer.
    let flushed = out.flush();
    let done = done?;
    flushed?;
    Ok(done)
}
impl DiffArgs {
    /// Run a comparison with these options, and return the exit code.
    fn show(
        self,
        json: bool,
        compare: impl FnOnce(&DiffOptions, &mut dyn Write) -> Result<Outcome>,
    ) -> Result<i32> {
        let mut opts = DiffOptions::default();
        opts.stat = self.stat;
        opts.regions = self.regions;
        opts.bytes = self.bytes;
        opts.json = json;
        opts.numbers = self.numbers;
        opts.limit = self.limit;
        opts.changes = self.changes;
        opts.only = self.only.map(|only| match only {
            Only::Added => Change::Added,
            Only::Removed => Change::Removed,
            Only::Changed => Change::Changed,
        });
        opts.changed_in = flat(self.changed_in);
        opts.columns = flat(self.columns);
        opts.key = flat(self.key);
        opts.key_numbers = self.key_numbers;
        opts.rename = (self.rename.as_chunks().0.iter())
            .map(|[old, new]| (old.clone(), new.clone()))
            .collect();
        opts.tolerance = self.tolerance;
        opts.sheet = self.sheet;
        opts.full = self.full;
        opts.width = self.width.map_or_else(terminal, usize::from);
        let found = answer(anstream::ColorChoice::Auto, !json, |color, out| {
            opts.color = color;
            compare(&opts, out)
        })?;
        Ok(i32::from(self.exit_code && found.different != 0))
    }
}
/// The limits from the options, or else from the environment.
fn limits(args: &LimitArgs) -> Result<Limits> {
    let var = |name: &'static str| match env::var(name) {
        Ok(text) if !text.is_empty() => Ok(Some((name, text))),
        Err(env::VarError::NotUnicode(_)) => Err(Error::invalid(format!("{name} is not Unicode"))),
        _ => Ok(None),
    };
    let (threads, memory, drive) = (var("DVN_THREADS")?, var("DVN_MEMORY")?, var("DVN_DRIVE")?);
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
/// The folder with the nearest lock, if no repository is nearer. A working tree of Git may
/// lie inside another one, and then the repository above is not its own.
fn loose(cwd: &Path) -> Option<&Path> {
    let mut above = cwd.ancestors();
    let has = |dir: &&Path| dir.join(".dvn").is_dir() || dir.join(Lock::NAME).is_file();
    above.find(has).filter(|dir| !dir.join(".dvn").is_dir())
}
/// Say how a problem in the options ends: help and the version are answers, and all else is
/// an error.
fn parse(json: bool) -> std::result::Result<Cli, i32> {
    Cli::try_parse().map_err(|e| {
        let answer = matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion);
        if answer {
            let _ = e.print();
        } else {
            let text = e.render().to_string();
            let text = text.trim_start_matches("error: ").trim_end();
            report(&late(Error::invalid(text)), json)
        }
        e.exit_code()
    })
}
fn execute(cli: Cli, cwd: &Path) -> Result<i32> {
    let json = cli.json;
    let limits = limits(&cli.limits)?;
    let command = cli.command;
    // What most commands answer: text for a person, or JSON.
    let say = |text: &dyn Fn(Paint) -> String, lines: &dyn Fn() -> String| -> Result<i32> {
        answer(anstream::ColorChoice::Auto, !json, |color, out| {
            let text = if json { lines() } else { text(Paint(color)) };
            Ok(out.write_all(text.as_bytes())?)
        })?;
        Ok(0)
    };
    if let Command::Init { profile, storage } = command {
        let profile = match profile {
            Chunks::Fixed => Profile::Fixed,
            Chunks::Cdc => Profile::Gear,
        };
        Repo::init_with_storage(cwd, profile, matches!(storage, Storage::Compact))?;
        git::shelter_or_warn(cwd, json);
        if git::linked(cwd) {
            let e = Error::invalid("this is a linked working tree of Git, and git worktree remove deletes it without asking, with the data and the history that dvn keeps here")
                .named("history-at-risk")
                .next("let Git refuse that", "git worktree lock .");
            git::warn(&e, json)
        }
        let place = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
        if let Some(service) = synced::service(&place, &|path| path.exists()) {
            let e = Error::invalid(format!("this folder is in {service}, and dvn is not tested in folders that a service copies to other computers. Such a service copies the history file by file, so another computer can hold it half written, and two computers that commit give it conflicting copies. Use the project from one computer at a time, let the copying finish in between, and keep a backup"))
                .named("synced-folder")
                .next("check the history after it was copied", "dvn verify");
            git::warn(&e, json)
        }
        let path = cwd.display().to_string();
        // Beside code in Git, the next step is the one that ties the two together.
        let next = match git::around(cwd) {
            true => {
                "  this folder is in a Git repository. To tie the data to its commits: dvn git on\n"
            }
            false => "",
        };
        return say(
            &|paint| {
                let head = paint.head(Tone::Good, "initialised");
                format!("{head} {path}\n{}", paint.soft(next))
            },
            &|| format!("{}\n", json::end().text("path", &path).line()),
        );
    }
    // A list of paths that turned out empty must not stand for everything.
    if let Command::Checkout { paths, .. } | Command::Commit { paths, .. } = &command
        && paths.is_empty()
        && env::args_os().any(|arg| arg == "--")
    {
        return Err(Error::invalid("no path follows --"));
    }
    let command = match command {
        Command::Git {
            command: GitCommand::Hook { args },
        } => {
            git::hooked(&args, limits);
            return Ok(0);
        }
        Command::Git {
            command: GitCommand::DiffDriver { args },
        } => return git::driver(&args, limits, terminal()).map(|()| 0),
        Command::Git {
            command: GitCommand::MergeDriver { files },
        } => return git::merge(&files).map(i32::from),
        Command::Git {
            command: GitCommand::Off,
        } => {
            let done = git::off(cwd)?;
            return say(&|paint| done.text(paint), &|| done.json());
        }
        command => command,
    };
    if let Command::Status {
        limit,
        lock: true,
        exit_code,
        ..
    } = &command
        && let Some(folder) = loose(cwd)
    {
        let lock = Lock::read(&folder.join(Lock::NAME))?;
        let status = answer::LockStatus {
            files: check_lock(folder, &lock, limits)?,
            tracked: None,
        };
        say(&|paint| status.text(&lock, *limit, paint), &|| {
            status.json(&lock)
        })?;
        return Ok(i32::from(*exit_code && status.different() != 0));
    }
    if let Command::Checkout {
        paths,
        output,
        force,
        ..
    } = &command
        && output.is_some()
        && (paths.len() != 1 || *force)
    {
        return Err(Error::invalid(
            "--output takes one path after -- and no --force",
        ));
    }
    // A flag has a value also when it is not given, so clap cannot require it.
    if let Command::Checkout {
        from: Some(_),
        lock: false,
        ..
    } = &command
    {
        return Err(Error::invalid("--from goes with --lock")
            .next("take the bundle alone", "dvn import FILE"));
    }
    let command = match command {
        Command::Show(args) => return show(args, json, limits, cwd),
        Command::Diff(mut args) if args.files.is_some() => {
            let files = args.files.take().unwrap_or_default();
            return args.show(json, |opts, out| {
                diff_files(&files[0], &files[1], limits, opts, out)
            });
        }
        Command::Diff(mut args) if args.lock.is_some() => {
            let files = args.lock.take().unwrap_or_default();
            let raw = std::mem::take(&mut args.paths);
            return args.show(json, |opts, out| {
                let open = || open(cwd, false, limits, json);
                git::compare(
                    &files,
                    &raw,
                    opts,
                    open,
                    |repo, raw| paths(repo, cwd, raw),
                    out,
                )
            });
        }
        command => command,
    };
    let writer = match &command {
        // Export only reads the repository, so it works beside an unresolved checkout.
        Command::Checkout { output, into, .. } => output.is_none() && into.is_none(),
        Command::Gc { dry_run, .. } => !dry_run,
        Command::Bundle { .. } | Command::Push { .. } => false,
        Command::Remote { command } => command.is_some(),
        Command::Forget { force, .. } => *force,
        Command::Tag { delete, name, .. } => delete.is_some() || name.is_some(),
        Command::Status { .. } | Command::Log { .. } | Command::Diff(_) | Command::Verify => false,
        _ => true,
    };
    // Two names of files without --files are a likely slip.
    let slip = match &command {
        Command::Diff(args) => match &args.revs[..] {
            [a, b] if cwd.join(a).is_file() && cwd.join(b).is_file() => {
                let (a, b) = (dvn_core::word(a), dvn_core::word(b));
                Some(format!("dvn diff --files {a} {b}"))
            }
            [a] if cwd.join(a).is_file() => Some(format!("dvn diff -- {}", dvn_core::word(a))),
            _ => None,
        },
        _ => None,
    };
    let hint = |e: Error| match &slip {
        Some(command) if e.code == 2 => e.next("compare these files", command.clone()),
        _ => e,
    };
    // For somebody who has Git already, this one command sets up all of it.
    let started = match &command {
        Command::Git {
            command: GitCommand::On { .. },
        } => git::start(cwd, json)?,
        _ => None,
    };
    let mut repo = open(cwd, writer, limits, json).map_err(hint)?;
    match command {
        Command::Init { .. } | Command::Show(_) => unreachable!("they were done before"),
        Command::Add { paths } => {
            let (files, skipped) = repo.find(cwd, &paths)?;
            let (files, shared) = git::choose(&repo, cwd, &paths, files)?;
            let mut done = repo.track(&files, true)?;
            done.skipped = skipped;
            let new = git::keep_ignored(&repo, json);
            say(
                &|paint| {
                    done.painted(true, paint) + &shared.text(paint) + &answer::ignored(&new, paint)
                },
                &|| {
                    let mut all = done.clone();
                    all.skipped += shared.skipped.len() as u64;
                    shared.json() + &answer::ignored_json(&new) + &all.json(true)
                },
            )
        }
        Command::Rm { paths: raw, .. } => {
            let files = paths(&repo, cwd, &raw)?;
            let done = repo.track(&files, false)?;
            git::include(&repo, &files).unwrap_or_else(|e| git::warn(&e, json));
            say(&|paint| done.painted(false, paint), &|| done.json(false))
        }
        Command::Status {
            exact,
            limit,
            lock: true,
            exit_code,
        } => {
            // This fails without a lock that can be used.
            let status = answer::LockStatus {
                files: repo.lock_status(exact)?,
                tracked: Some(repo.tracked()),
            };
            let lock = repo.lock().cloned().unwrap_or_default();
            say(&|paint| status.text(&lock, limit, paint), &|| {
                status.json(&lock)
            })?;
            Ok(i32::from(exit_code && status.different() != 0))
        }
        Command::Status { exact, limit, .. } => {
            let status = repo.status(exact)?;
            say(&|paint| status.painted(limit, paint), &|| status.json())
        }
        Command::Commit {
            message,
            device,
            paths: raw,
        } => {
            let files = paths(&repo, cwd, &raw)?;
            repo.set_device(match device {
                Hasher::Auto | Hasher::Cpu => Device::Cpu,
                Hasher::Cuda => Device::Cuda {
                    required: true,
                    batch_mib: 64,
                },
            });
            git::notes_later(&mut repo);
            let start = Instant::now();
            let interactive = io::stderr().is_terminal() && !json;
            let mut last = start;
            let done = repo.commit_files(&message, &files, |p| {
                if interactive && last.elapsed().as_secs() >= 1 {
                    let line = format!(
                        "{} MiB scanned, {} MiB encoded: {}",
                        p.logical_bytes >> 20,
                        p.new_payload_bytes >> 20,
                        p.path
                    );
                    tell(|paint| paint.soft(&line) + "\n");
                    last = Instant::now();
                }
                std::ops::ControlFlow::Continue(())
            })?;
            git::upgraded(&repo, json);
            let new = git::keep_ignored(&repo, json);
            let staged = git::stage(&repo, json);
            say(
                &|paint| {
                    done.painted(paint)
                        + &answer::ignored(&new, paint)
                        + &answer::staged(&staged, paint)
                },
                &|| answer::ignored_json(&new) + &answer::staged_json(&staged, done.json()),
            )?;
            if interactive {
                let time = format!("{:.3} s", start.elapsed().as_secs_f64());
                tell(|paint| paint.soft(&time) + "\n")
            }
            Ok(0)
        }
        Command::Log { limit, paths: raw } => {
            let limit = limit.or((!json).then_some(20));
            // Beside each commit, the branches and tags of Git that use its data. Without
            // them the log is still whole.
            let tips = match repo.lock() {
                Some(_) => git::tips(repo.root()).unwrap_or_default(),
                None => Vec::new(),
            };
            let log = repo.log_beside(limit, &paths(&repo, cwd, &raw)?, &tips)?;
            say(&|paint| log.painted(paint), &|| log.json())
        }
        Command::Tag { delete, name, rev } => {
            if let Some(name) = delete {
                let tag = repo.untag(&name)?;
                return say(&|paint| answer::tagged(&tag, false, paint), &|| {
                    answer::tagged_json(&tag, false)
                });
            }
            let Some(name) = name else {
                let all = repo.tags()?;
                return say(&|paint| answer::tags(&all, paint), &|| {
                    answer::tags_json(&all)
                });
            };
            let rev = match rev {
                Some(rev) => rev,
                None => repo.current()?,
            };
            if rev.starts_with("git:") || name.eq_ignore_ascii_case("git") {
                let why = "a tag names a commit of dvn, and git: stands for those of Git";
                return Err(Error::invalid(why));
            }
            let tag = repo.tag(&name, &rev)?;
            say(&|paint| answer::tagged(&tag, true, paint), &|| {
                answer::tagged_json(&tag, true)
            })
        }
        Command::Git { command } => {
            let tables = match command {
                GitCommand::On {
                    table_ids: true, ..
                } => Some(true),
                GitCommand::On {
                    no_table_ids: true, ..
                } => Some(false),
                _ => None,
            };
            let mut done = git::on(&mut repo, cwd, tables, json)?;
            done.started = started.map(|path| path.display().to_string());
            say(&|paint| done.text(paint), &|| done.json())
        }
        Command::Revert { rev } => {
            git::notes_later(&mut repo);
            let done = repo.revert(&rev)?;
            git::upgraded(&repo, json);
            let staged = git::stage(&repo, json);
            say(
                &|paint| done.painted(paint) + &answer::staged(&staged, paint),
                &|| answer::staged_json(&staged, done.json()),
            )
        }
        Command::Verify => match repo.verify() {
            Ok(done) => say(&|paint| done.painted(paint), &|| done.json()),
            Err(e) if e.code == 4 => {
                // The answer is what is lost, and the error says why.
                let damage = repo.damage()?;
                say(&|paint| damage.painted(paint), &|| damage.json())?;
                Err(e)
            }
            Err(e) => Err(e),
        },
        Command::Recover => {
            let done = repo.recovery();
            say(&|paint| done.painted(paint), &|| done.json())
        }
        Command::Gc { dry_run } => {
            let done = repo.gc(dry_run)?;
            say(&|paint| done.painted(paint), &|| done.json())
        }
        Command::Bundle {
            output,
            since,
            revs,
        } => {
            let names = revs.iter().chain(&since).map(String::as_str);
            git::name(&mut repo, names)?;
            let done = repo.bundle(&revs, since.as_deref(), &cwd.join(output))?;
            say(&|paint| done.painted(paint), &|| done.json())
        }
        Command::Import { file } => {
            git::notes_later(&mut repo);
            let done = import(&mut repo, cwd, &file)?;
            git::upgraded(&repo, json);
            say(&|paint| done.painted(paint), &|| done.json())
        }
        Command::Remote { command: None } => {
            let all = repo.remotes()?;
            say(
                &|_| {
                    let line = |(name, folder): (&String, &PathBuf)| {
                        format!("{name}  {}\n", dvn_core::visible(&folder.to_string_lossy()))
                    };
                    match all.is_empty() {
                        true => "no remote. Name a folder: dvn remote add NAME FOLDER\n".into(),
                        false => all.iter().map(line).collect(),
                    }
                },
                &|| {
                    let mut out = String::new();
                    for (name, folder) in &all {
                        let mut line = dvn_core::json::Object::new("remote");
                        line.text("name", name)
                            .text("folder", &folder.to_string_lossy());
                        out += &(line.line() + "\n")
                    }
                    let mut end = dvn_core::json::end();
                    end.number("remotes", all.len() as u64);
                    out + &end.line() + "\n"
                },
            )
        }
        Command::Remote {
            command: Some(RemoteCommand::Add { name, folder }),
        } => {
            let folder = std::path::absolute(cwd.join(folder))?;
            repo.remote_add(&name, &folder)?;
            let shown = dvn_core::visible(&folder.to_string_lossy());
            say(
                &|paint| {
                    format!(
                        "{} {name} at {shown}\nThe folder will hold the data in full and not encrypted: whoever can read it can read the data.\n",
                        paint.strong("added:")
                    )
                },
                &|| {
                    let mut end = dvn_core::json::end();
                    end.text("name", &name)
                        .text("folder", &folder.to_string_lossy());
                    end.line() + "\n"
                },
            )
        }
        Command::Remote {
            command: Some(RemoteCommand::Rm { name }),
        } => {
            repo.remote_remove(&name)?;
            say(
                &|paint| {
                    format!(
                        "{} {name}. Its folder stays as it is.\n",
                        paint.strong("removed:")
                    )
                },
                &|| {
                    let mut end = dvn_core::json::end();
                    end.text("name", &name);
                    end.line() + "\n"
                },
            )
        }
        Command::Push { remote } => {
            let done = repo.push(remote.as_deref())?;
            say(&|paint| done.painted(paint), &|| done.json())
        }
        Command::Fetch { remote } => {
            git::notes_later(&mut repo);
            let done = repo.fetch(remote.as_deref())?;
            git::upgraded(&repo, json);
            say(&|paint| done.painted(paint), &|| done.json())
        }
        Command::Forget {
            force,
            remote,
            paths: raw,
        } => {
            let names = paths(&repo, cwd, &raw)?;
            let tips = git::tips(repo.root()).unwrap_or_else(|mut e| {
                e.message = format!(
                    "Git was not asked which of these versions its branches and tags name: {}",
                    e.message
                );
                git::warn(&e, json);
                Vec::new()
            });
            let done = repo.forget_beside(&names, force, &tips)?;
            // Without --force nothing goes anywhere.
            let there = match remote.filter(|_| force) {
                Some(name) => Some(repo.forget_remote(Some(&name))?),
                None => None,
            };
            say(
                &|paint| {
                    done.painted(paint)
                        + &there.as_ref().map_or(String::new(), |t| t.painted(paint))
                },
                &|| there.as_ref().map_or(String::new(), |t| t.json()) + &done.json(),
            )
        }
        Command::Diff(args) => {
            let paths = paths(&repo, cwd, &args.paths)?;
            let named = |text: &str| match git::split(text) {
                Some((rev, path)) => Ok((rev.to_string(), repo.path(cwd, path)?)),
                None => Err(Error::invalid(format!("expected REV:PATH, not {text}"))),
            };
            let revs = args.revs.clone();
            let pair = match &revs[..] {
                [old, new] if git::split(old).or(git::split(new)).is_some() => {
                    if !paths.is_empty() {
                        return Err(Error::invalid("REV:PATH already names the file"));
                    }
                    Some((named(old)?, named(new)?))
                }
                _ => None,
            };
            match &pair {
                Some((old, new)) => git::name(&mut repo, [&old.0[..], &new.0])?,
                None => git::name(&mut repo, revs.iter().map(String::as_str))?,
            }
            args.show(json, |opts, out| match &pair {
                Some((old, new)) => {
                    repo.diff_between((&old.0, &old.1), (&new.0, &new.1), opts, out)
                }
                None => repo.diff(&revs, &paths, opts, out).map_err(hint),
            })
        }
        Command::Checkout {
            force,
            output,
            into,
            lock,
            from,
            rev,
            paths: raw,
        } => {
            let selected = paths(&repo, cwd, &raw)?;
            if let Some(from) = from {
                git::notes_later(&mut repo);
                let mut taken = import(&mut repo, cwd, &from)?;
                git::upgraded(&repo, json);
                // The checkout that follows is what it would advise.
                taken.behind = 0;
                // A program gets one answer, that of the checkout.
                if !json {
                    say(&|paint| taken.painted(paint), &String::new)?;
                }
            }
            if lock {
                // Also if it is refused: the files may be here all the same.
                git::keep_out(&repo).unwrap_or_else(|e| git::warn(&e, json));
                let done = repo.checkout_lock(&selected, force)?;
                return say(&|paint| done.painted(paint), &|| done.json());
            }
            let rev = rev.unwrap_or_default();
            git::name(&mut repo, [&rev[..]])?;
            if let Some(dest) = into {
                let (files, bytes) = repo.export_into(&rev, &selected, &dest)?;
                let dest = dest.display().to_string();
                return say(
                    &|paint| {
                        format!(
                            "{} {}, {} bytes to {dest}\n",
                            paint.head(Tone::Good, "wrote"),
                            answer::files(files),
                            answer::group(bytes)
                        )
                    },
                    &|| {
                        let mut end = json::end();
                        end.text("path", &dest)
                            .number("files", files)
                            .number("bytes", bytes);
                        format!("{}\n", end.line())
                    },
                );
            }
            let Some(dest) = output else {
                let done = repo.checkout(&rev, &selected, force)?;
                return say(&|paint| done.painted(paint), &|| done.json());
            };
            if dest.as_os_str() == "-" {
                // The bytes of the file are the whole answer.
                answer(anstream::ColorChoice::Never, false, |_, out| {
                    repo.write_revision_file(&rev, &selected[0], out)
                })?;
                return Ok(0);
            }
            let size = repo.export(&rev, &selected[0], &dest)?;
            let dest = dest.display().to_string();
            say(
                &|paint| {
                    format!(
                        "{} {} bytes to {dest}\n",
                        paint.head(Tone::Good, "wrote"),
                        answer::group(size)
                    )
                },
                &|| {
                    let mut end = json::end();
                    format!("{}\n", end.text("path", &dest).number("bytes", size).line())
                },
            )
        }
    }
}
fn open(cwd: &Path, writer: bool, limits: Limits, json: bool) -> Result<Repo> {
    let repo = Repo::open_with(cwd, writer, limits)?;
    // The command at hand does not depend on it, and init has said what stands in the way.
    let _ = git::shelter(repo.root());
    if let Some(warning) = repo.warning() {
        match json {
            true => eprintln!("{}", warning.warning_json()),
            false => tell(|paint| warning.warning_painted(paint)),
        }
    }
    Ok(repo)
}
fn show(args: ShowArgs, json: bool, limits: Limits, cwd: &Path) -> Result<i32> {
    let mut opts = ShowOptions::default();
    opts.rows = args.rows;
    opts.limit = args.limit;
    opts.columns = flat(args.columns);
    opts.sheet = args.sheet;
    opts.full = args.full;
    opts.table_id = args.table_id;
    opts.json = json;
    opts.width = args.width.map_or_else(terminal, usize::from);
    let file = Path::new(&args.file);
    // A drive such as C: is no revision.
    let stored = match git::split(&args.file) {
        None if args.file.starts_with("git:") && !cwd.join(file).exists() => {
            let why = format!("{} names no file. Expected git:REV:PATH", args.file);
            return Err(Error::invalid(why));
        }
        Some((rev, path)) if rev.len() > 1 && !cwd.join(file).exists() => Some((rev, path)),
        _ => None,
    };
    let repo = match stored {
        Some((rev, path)) => {
            let mut repo = open(cwd, false, limits, json)?;
            let path = repo.path(cwd, path)?;
            git::name(&mut repo, [rev])?;
            Some((repo, path))
        }
        None => None,
    };
    answer(anstream::ColorChoice::Auto, !json, |color, out| {
        opts.color = color;
        match (&repo, stored) {
            (Some((repo, path)), Some((rev, _))) => repo.show(rev, path, &opts, out),
            _ => show_file(file, limits, &opts, out),
        }
    })?;
    Ok(0)
}
/// The error, or a clearer one if its cause is an option after `--`, where every word is
/// a name.
fn late(mut e: Error) -> Error {
    let args: Option<Vec<String>> = env::args_os()
        .skip(1)
        .map(|a| a.into_string().ok())
        .collect();
    let args = args.unwrap_or_default();
    let Some(at) = args.iter().position(|arg| arg == "--") else {
        return e;
    };
    if !["usage", "unknown-path", "file-not-found"].contains(&e.name) {
        return e;
    }
    let (before, after) = (&args[..at], &args[at + 1..]);
    let mut root = Cli::command();
    root.build();
    let Some(command) = before.iter().find_map(|arg| root.find_subcommand(arg)) else {
        return e;
    };
    // How many words an option takes with it, if this is one.
    let option = |word: &str| {
        let (name, value) = match word.split_once('=') {
            Some((name, _)) => (name, true),
            None => (word, false),
        };
        let arg = command.get_arguments().find(|arg| {
            let short = arg.get_short().map(|c| format!("-{c}"));
            let long = arg.get_long().map(|long| format!("--{long}"));
            short.as_deref() == Some(name) || long.as_deref() == Some(name)
        })?;
        let values = arg.get_num_args().map_or(1, |n| n.max_values());
        let more = arg.get_action().takes_values() && !value;
        Some(if more { values } else { 0 })
    };
    // A file may have such a name. Then the error is about something else.
    let meant = after.iter().find(|word| {
        option(word).is_some()
            && match &e.path {
                Some(path) => path.rsplit(['/', '\\']).next() == Some(word),
                None => !Path::new(word).exists(),
            }
    });
    let Some(meant) = meant else { return e };
    e.message = format!("{meant} comes after --, so it was not read as an option");
    e.next.clear();
    let (mut options, mut names) = (Vec::new(), Vec::new());
    let mut words = after.iter();
    while let Some(word) = words.next() {
        match option(word) {
            Some(values) => {
                options.push(word);
                options.extend(words.by_ref().take(values))
            }
            None => names.push(word),
        }
    }
    // Without a name, the command would be about every file.
    let all = || before.iter().chain(options.iter().copied());
    if names.is_empty() || args.iter().any(|arg| arg.contains(char::is_control)) {
        return e;
    }
    let purpose = match all().any(|arg| arg == "--force") {
        true => "destroy changes, with options before --",
        false => "put options before --",
    };
    let words: Vec<String> = all().map(|arg| dvn_core::word(arg)).collect();
    let names: Vec<String> = names.into_iter().map(|arg| dvn_core::word(arg)).collect();
    e.next(
        purpose,
        format!("dvn {} -- {}", words.join(" "), names.join(" ")),
    )
}
fn report(e: &Error, json: bool) {
    match json {
        true => eprintln!("{}", e.json()),
        false => tell(|paint| e.painted(paint)),
    }
}
/// Where the repository is, if not here. Paths in errors start there.
fn root(cwd: &Path) -> Option<&Path> {
    let mut above = cwd.ancestors();
    let root = above.find(|dir| dir.join(".dvn").is_dir())?;
    (root != cwd).then_some(root)
}
fn main() {
    if env::args_os().len() < 2 {
        let _ = Cli::command().print_long_help();
        return;
    }
    // The parser may fail before it knows, and then the error has to be JSON as well.
    let before = env::args_os().take_while(|arg| arg != "--");
    let before: Vec<_> = before.collect();
    let json = before.iter().any(|arg| arg == "--json");
    let never = |two: &[std::ffi::OsString]| two[0] == "--color" && two[1] == "never";
    if before.iter().any(|arg| arg == "--color=never") || before.windows(2).any(never) {
        colour(ColorChoice::Never)
    }
    let run = |cli: Cli| {
        let cwd = env::current_dir()?;
        // These name files from here and not from the root.
        let here = match &cli.command {
            Command::Show(args) => cwd.join(&args.file).exists(),
            Command::Diff(args) => args.files.is_some(),
            _ => false,
        };
        execute(cli, &cwd).map_err(|mut e| {
            if e.name == "bad-lock"
                && let Some(top) = cwd.ancestors().find(|dir| dir.join(".dvn").is_dir())
            {
                git::way_out(top, &mut e)
            }
            if !here
                && let Some(root) = root(&cwd)
                && e.next.iter().any(|(_, command)| command.contains(" -- "))
            {
                let root = dvn_core::word(&root.display().to_string());
                e.next.insert(0, ("first go to", format!("cd {root}")))
            }
            e
        })
    };
    let code = match parse(json) {
        Err(code) => code,
        Ok(cli) => match run({
            colour(cli.color);
            cli
        }) {
            Ok(code) => code,
            // Whoever reads the answer has seen enough, as with `head`.
            Err(e) if e.name == "output-closed" => 0,
            Err(e) => {
                let e = late(e);
                report(&e, json);
                e.code
            }
        },
    };
    std::process::exit(code)
}

/// Take the versions of a bundle, which is a file or lies at a web address.
fn import(repo: &mut Repo, cwd: &Path, source: &Path) -> Result<dvn_core::Taken> {
    match source.to_str().filter(|text| web::is_address(text)) {
        Some(address) => repo.import_from(&web::name(address), web::open(address)?),
        None => repo.import(&cwd.join(source)),
    }
}
