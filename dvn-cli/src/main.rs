mod answer;
mod git;
mod synced;
mod todo;
use anstream::AutoStream;
use clap::{Args, ColorChoice, CommandFactory, Parser, Subcommand, ValueEnum, error::ErrorKind};
use dvn_core::{
    AddOptions, Change, Device, DiffOptions, Drive, Error, Limits, Lock, Outcome, Paint, Profile,
    Repo, Reset, Result, ShowOptions, Start, Tone, check_lock, diff_files, json, show_file,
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

A revision is HEAD, a branch, REMOTE/BRANCH, a tag, or the first 8 or more digits of a commit
ID. ~N after it goes N commits back, and ^2 to the second parent of a merge. HEAD@{N} and
BRANCH@{N} are where it was N moves ago, and stash@{N} is an entry of the stash. After
\"dvn git on\", git:REV is the data that belongs to a commit of Git, such as git:main. data:ID
is the newest commit with the data that \"dvn log\" shows this ID for, by its first 8 or more
digits.
Only file bytes and relative UTF-8 paths are versioned. Filesystem metadata, ACLs,
timestamps, alternate streams, hard-link topology, sparse layout and xattrs are excluded.
Close programs that write to tracked files before commit or checkout.
Deleted bytes remain in history. Keep a separate backup for device loss.";
const DIFF: &str = "\
In files of lines and in SAS, Stata, SPSS, R, Parquet, Feather and Excel files, diff shows
the rows that differ as a table: +++ added, --- removed, -> changed, with old->new in each
cell that changed.
For scientific arrays, diff compares the same positions. It matches named arrays
and table fields by name and coordinates. FITS, NIfTI and NetCDF readings include
the scale and offset. Complex numbers have separate real and imaginary parts.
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

  dvn diff --no-index old.csv new.csv            two files on the disk
  dvn diff HEAD~3:prices.csv HEAD:prices_v2.csv  two files in the history
  dvn diff git:main                              the data of a commit of Git";
const CHECKOUT: &str = "\
As in Git, `dvn checkout NAME` goes to a branch and `dvn checkout REV` to a commit on no
branch: HEAD moves, and the files that differ between the two commits are put in place.

With paths after --, HEAD stays where it is. In a standalone repository, `dvn checkout -- PATH`
restores the working file from the index and leaves staged changes intact. With a revision,
`dvn checkout REV -- PATH` restores and stages that version. Use . for the current folder.

With dvn.lock the branches of Git lead, and `dvn checkout REV` restores every file.

With --lock, the files are those that dvn.lock names, which Git keeps beside the code. A file
is replaced without --force if a commit has what it holds now.";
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
  dvn status --lock                 whether the files are those of dvn.lock
  dvn status --exit-code git:HEAD   check the committed inputs before a script runs

With a separate data remote, set by dvn remote add origin PATH:
  dvn push                          send this Git branch and its data history
  dvn fetch                         get the data histories without changing files
  dvn checkout --lock               put them in place";
const SHOW: &str = "\
Shows rows from a file on disk or in history. Reads CSV and other text, SAS, Stata,
SPSS, R, Parquet, Feather and Excel files, NumPy arrays and archives, FITS images
and tables, NIfTI volumes, MRC maps, HDF5 datasets, NetCDF and MATLAB variables.

  dvn show loans.dta
  dvn show HEAD~3:loans.sas7bdat --rows 501:520 --columns loan,rate
  dvn show book.xlsx --sheet Notes
  dvn show volume.nii.gz --rows 257:260 --columns 1,2,3
  dvn show run.h5 --limit 10

In files of text, rows are lines, and line 1 often holds the names of the columns.";

/// Version control for large data files, with the commands of Git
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
    /// Memory budget, e.g. 2GiB [default: half of RAM] [env: DVN_MEMORY]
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
    /// Start a repository in the current folder, or in DIR
    Init {
        /// Make a repository without working files, for others to clone and push to
        #[arg(long)]
        bare: bool,
        /// How files are cut into chunks
        #[arg(long, value_enum, default_value = "cdc")]
        profile: Chunks,
        /// How chunks are stored
        #[arg(long, value_enum, default_value = "compact")]
        storage: Storage,
        /// The folder, which is made if it is not there [default: the current folder]
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },
    /// Make a repository from another one, with its commits and its files
    #[command(
        long_about = "Make a repository from another one.\n\nThe new repository gets every commit that the branches of the other lead to, and the files of the branch that the other is on. It knows the other as the remote `origin`, and its branch follows the branch there, so `dvn pull` and `dvn push` need no names.\n\nPATH is the folder of a repository, bare or with working files, or `file://` and its path. A repository on another machine is `ssh://HOST/PATH` or `HOST:PATH`: dvn reaches it through `ssh`, and dvn has to be installed there. One on a web server is `https://HOST/PATH`. Where the server starts `dvn http-backend`, dvn fetches from it and pushes to it. Where it only gives out the files, dvn reads them and cannot push. Without DIR the clone goes into a folder of the same name below the current one."
    )]
    Clone {
        /// Make a clone without working files, which has the branches of the other as its own
        #[arg(long)]
        bare: bool,
        /// Start on this branch of the other repository instead of the one that it is on
        #[arg(short, long, value_name = "NAME")]
        branch: Option<String>,
        /// The repository to clone: a folder, ssh://HOST/PATH or HOST:PATH, or https://HOST/PATH
        #[arg(value_name = "PATH")]
        source: String,
        /// The folder for the clone, which is new or empty
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },
    /// Stage what files hold for the next commit. With dvn git on, only track them
    Add {
        /// Every file of the repository, and as removed every tracked file that is gone
        #[arg(short = 'A', long, conflicts_with = "update")]
        all: bool,
        /// Only files that are tracked already
        #[arg(short, long)]
        update: bool,
        /// Also a file that .dvnignore leaves out
        #[arg(short, long)]
        force: bool,
        /// Files and folders to stage. Put -- before a name that starts with a dash
        #[arg(value_name = "PATH", required_unless_present_any = ["all", "update"])]
        paths: Vec<String>,
    },
    /// Delete files and stage that, or with --cached only stop tracking them
    Rm {
        /// Leave the working files where they are
        #[arg(long)]
        cached: bool,
        /// Delete a file even if it holds content that no commit has
        #[arg(short, long)]
        force: bool,
        /// Take every tracked file of a folder
        #[arg(short)]
        recursive: bool,
        /// Files to remove
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<String>,
    },
    /// Show what is staged, what changed and what is not tracked
    Status {
        /// One line for each file, as git status -s
        #[arg(short, long, conflicts_with_all = ["lock", "exit_code", "rev"])]
        short: bool,
        /// With -s, a first line with the branch and the one that it follows
        #[arg(short, long, requires = "short")]
        branch: bool,
        /// Read every tracked file instead of trusting its size and time
        #[arg(long)]
        exact: bool,
        /// How many files to list [default: 100]
        #[arg(long, value_name = "N")]
        limit: Option<u64>,
        /// Check the bytes of each file against dvn.lock. This needs no repository
        #[arg(long)]
        lock: bool,
        /// Check the lock and exit with 1 if any file differs or is missing
        #[arg(long)]
        exit_code: bool,
        /// Check against the lock in a Git commit, such as git:HEAD
        #[arg(value_name = "git:REV")]
        rev: Option<String>,
    },
    /// Record what is staged, or with -a every tracked file as it is
    #[command(
        after_long_help = "After a script writes the file, on every run:\n  dvn add loans.dta\n  dvn commit -m \"Update loans\"\n\nTo save changes and removals of all tracked files:\n  dvn commit -am \"Correct rates\""
    )]
    Commit {
        /// Take changes and removals of tracked files. New files need dvn add first
        #[arg(short, long)]
        all: bool,
        /// What this version is, for the log
        #[arg(
            short,
            long,
            allow_hyphen_values = true,
            required_unless_present = "amend"
        )]
        message: Option<String>,
        /// Replace the last commit by this one. Without -m it keeps its message
        #[arg(long)]
        amend: bool,
        /// Keep the message of the commit that is replaced, which --amend does anyway
        #[arg(long, requires = "amend", conflicts_with = "message")]
        no_edit: bool,
        /// Where chunk IDs are computed
        #[arg(long, value_enum, default_value = "auto")]
        device: Hasher,
        /// Only these files. The others stay as they were in the last commit
        #[arg(value_name = "PATH")]
        paths: Vec<String>,
    },
    /// List the commits, the newest first
    #[command(
        after_help = "Follow one row through the commits that changed it:\n  dvn log --key loan=2 --columns rate -- loans.csv\n  dvn log --key loan=2,year=2024 -- loans.dta"
    )]
    Log {
        /// How many commits to list [default: 20, and all with --json]
        #[arg(short = 'n', long = "max-count", alias = "limit", value_name = "N")]
        limit: Option<u64>,
        /// One line for each commit
        #[arg(long)]
        oneline: bool,
        /// Draw branches and merges beside the commits
        #[arg(long)]
        graph: bool,
        /// Only changes to this row. Give one file after --
        #[arg(long, value_name = "COLUMN=VALUE")]
        key: Vec<Names>,
        /// Only changes in these columns, given by name or number
        #[arg(long, requires = "key", value_name = "COLUMNS")]
        columns: Vec<Names>,
        /// The sheet of an Excel workbook to read
        #[arg(long, requires = "key", value_name = "NAME")]
        sheet: Option<String>,
        /// The commits leading to this revision. A..B lists those only on B, A...B those
        /// on either side but not both [default: HEAD]
        rev: Option<String>,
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
    /// Print the branch that HEAD names. On no branch the command fails
    SymbolicRef {
        /// Leave off refs/heads/
        #[arg(long)]
        short: bool,
        /// On no branch, say nothing and exit with 1
        #[arg(short, long)]
        quiet: bool,
        /// The name to read
        #[arg(value_parser = ["HEAD"])]
        name: String,
    },
    /// List the branches, or make, rename or delete one
    Branch {
        /// Delete NAME if merged into its upstream or, without one, HEAD
        #[arg(short = 'd', long, conflicts_with_all = ["rename", "force_delete"])]
        delete: bool,
        /// Delete the branch NAME, whatever leads to its commits
        #[arg(short = 'D', conflicts_with = "rename")]
        force_delete: bool,
        /// Accepted as in Git. The list always has the commit of each branch
        #[arg(short, long)]
        verbose: bool,
        /// Rename the branch OLD, or the one that HEAD names, to NEW
        #[arg(short = 'm', long = "move")]
        rename: bool,
        /// List the branches of remotes as well
        #[arg(short = 'a', long)]
        all: bool,
        /// Let NAME, or the branch of HEAD, follow the branch UPSTREAM, as origin/main
        #[arg(short = 'u', long = "set-upstream-to", value_name = "UPSTREAM",
            conflicts_with_all = ["delete", "force_delete", "rename", "all"])]
        upstream: Option<String>,
        /// Let it follow no branch any more
        #[arg(long, conflicts_with_all = ["delete", "force_delete", "rename", "all", "upstream"])]
        unset_upstream: bool,
        /// NAME [REV] for a new branch at REV [default: HEAD]. Without it, the branches
        /// are listed
        #[arg(value_name = "NAME")]
        names: Vec<String>,
    },
    /// Go to another branch, and put its files in place
    Switch {
        /// Make the branch NAME first, at REV [default: HEAD]
        #[arg(short = 'c', long, value_name = "NAME", conflicts_with = "detach")]
        create: Option<String>,
        /// Go to the commit REV, on no branch
        #[arg(long)]
        detach: bool,
        /// Make every tracked file what the commit has, and lose changes that are not
        /// committed
        #[arg(long)]
        discard_changes: bool,
        /// The branch, or with -c and --detach the revision
        #[arg(value_name = "NAME")]
        target: Option<String>,
    },
    /// Make working files what the index has, or the index what a commit has
    Restore {
        /// The commit to take the files from [default: the index, and HEAD with --staged]
        #[arg(short, long, value_name = "REV")]
        source: Option<String>,
        /// Restore the index, and leave the working files
        #[arg(short = 'S', long)]
        staged: bool,
        /// Restore the working files. With --staged, both
        #[arg(short = 'W', long)]
        worktree: bool,
        /// In a merge, make an unmerged file what this branch has
        #[arg(long, conflicts_with_all = ["source", "staged", "worktree", "theirs"])]
        ours: bool,
        /// In a merge, make an unmerged file what the other side has
        #[arg(long, conflicts_with_all = ["source", "staged", "worktree"])]
        theirs: bool,
        /// Files and folders to restore. `.` in the top folder is every file
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<String>,
    },
    /// Bring the commits of another branch into this one
    #[command(
        long_about = "Bring the commits of another branch, a tag or a commit into the branch of HEAD.\n\nThe branch moves forward if it can. Otherwise each file that only one side changed is taken from that side, and a commit with two parents is made. Files are compared as a whole, by their IDs, and no content is read.\n\nA file that both sides changed is unmerged. dvn writes nothing into it: it stays as this branch has it. `dvn status` lists such files, and `dvn diff --theirs` shows what the other side has. Make each file right, or take a side whole with `dvn restore --ours PATH` or `--theirs`, then `dvn add PATH` and `dvn merge --continue`. `dvn merge --abort` goes back to before the merge."
    )]
    Merge {
        /// Only move the branch forward, and refuse if that takes a new commit
        #[arg(long, conflicts_with_all = ["no_ff", "proceed", "abort"])]
        ff_only: bool,
        /// Make a commit with two parents also where the branch could move forward
        #[arg(long, conflicts_with_all = ["proceed", "abort"])]
        no_ff: bool,
        /// End a merge whose files are all settled
        #[arg(long = "continue", conflicts_with_all = ["abort", "name", "message"])]
        proceed: bool,
        /// Go back to before the merge
        #[arg(long, conflicts_with_all = ["name", "message"])]
        abort: bool,
        /// The message of the commit [default: as Git writes it, Merge branch 'NAME']
        #[arg(short, long, value_name = "TEXT")]
        message: Option<String>,
        /// The branch, tag or commit to merge
        #[arg(value_name = "NAME", required_unless_present_any = ["proceed", "abort"])]
        name: Option<String>,
    },
    /// Move the branch to a commit, or take files out of the next commit
    Reset {
        /// Move only the branch. What was committed since is staged
        #[arg(long, conflicts_with_all = ["mixed", "hard"])]
        soft: bool,
        /// Move the branch and the index, and leave the working files [default]
        #[arg(long, conflicts_with = "hard")]
        mixed: bool,
        /// Move the branch, the index and the working files, and lose changes that are
        /// not committed
        #[arg(long)]
        hard: bool,
        /// The commit to go to [default: HEAD]
        #[arg(value_name = "REV")]
        rev: Option<String>,
        /// Only these files, in the index: the branch stays
        #[arg(last = true, value_name = "PATH")]
        paths: Vec<String>,
    },
    /// Go to a branch or a commit, restore files, or export them with --output and --into
    #[command(after_long_help = CHECKOUT)]
    Checkout {
        /// Discard pending changes to the files that are restored
        #[arg(short, long)]
        force: bool,
        /// Make the branch NAME at REV [default: HEAD] and go to it
        #[arg(short = 'b', value_name = "NAME", conflicts_with_all = ["output", "into", "lock"])]
        branch: Option<String>,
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
        /// The branch or commit to go to, or the source of the files
        rev: Option<String>,
        /// Only restore these files, and leave HEAD where it is
        #[arg(last = true, value_name = "PATH")]
        paths: Vec<String>,
    },
    /// List the names of commits, or give one a name
    Tag {
        /// Delete this tag. The commit stays
        #[arg(short = 'd', long, value_name = "NAME", conflicts_with_all = ["name", "rev"])]
        delete: Option<String>,
        /// List the tags, as without a name
        #[arg(short = 'l', long, conflicts_with_all = ["name", "rev", "delete"])]
        list: bool,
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
    /// Undo what a commit changed, with a new commit
    Revert {
        /// The commit to undo
        #[arg(value_name = "COMMIT")]
        rev: String,
    },
    /// Answer one fetch or clone from another machine, and end. ssh starts this, not people
    #[command(hide = true)]
    UploadPack {
        /// The folder of the repository, with %XX for what a shell would change
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// Answer one push from another machine, and end. ssh starts this, not people
    #[command(hide = true)]
    ReceivePack {
        /// The folder of the repository, with %XX for what a shell would change
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// Answer one request that a web server passes on, and end. The web server starts this
    /// as a CGI program, as it starts git http-backend, and not people
    #[command(hide = true)]
    HttpBackend,
    /// Apply what commits changed, each as a new commit here
    #[command(
        long_about = "Apply what commits changed, each as a new commit after HEAD with the message and the author of its commit.\n\nA commit is applied by file: a file that it changed and that is here as it was before that commit becomes what the commit made of it. If the change is here already, the pick stops. Use `dvn cherry-pick --skip` to go on. If a commit changed a file that was changed here as well, the cherry-pick stops there: the file stays as it is here, and `dvn status` lists it as unmerged. Settle it as in a merge, with `dvn add`, and go on with --continue."
    )]
    CherryPick {
        /// Go on after the files of the commit that stopped are settled
        #[arg(long = "continue", conflicts_with_all = ["skip", "abort"])]
        proceed: bool,
        /// Pass over the commit that stopped
        #[arg(long, conflicts_with = "abort")]
        skip: bool,
        /// Go back to before the cherry-pick
        #[arg(long)]
        abort: bool,
        /// The commits, or A..B for those that lead to B and not to A
        #[arg(
            value_name = "COMMIT",
            required_unless_present_any = ["proceed", "skip", "abort"],
            conflicts_with_all = ["proceed", "skip", "abort"]
        )]
        commits: Vec<String>,
    },
    /// Put the commits of this branch after another commit
    #[command(
        long_about = "Put the commits of this branch after another commit.\n\nThe commits that lead to HEAD and not to UPSTREAM are applied one after the other, each as a new commit, after UPSTREAM or after the commit that --onto names. Then the branch names the last of them. The old commits stay in the repository for as long as the reflog names them. Merges are left out: what they brought in is applied commit by commit.\n\nIf a commit changed a file that was changed there as well, the rebase stops: settle the file as in a merge, with `dvn add`, and go on with --continue. A branch that others have fetched should not be rebased: they have the old commits."
    )]
    Rebase {
        /// Go on after the files of the commit that stopped are settled
        #[arg(long = "continue", conflicts_with_all = ["skip", "abort"])]
        proceed: bool,
        /// Pass over the commit that stopped
        #[arg(long, conflicts_with = "abort")]
        skip: bool,
        /// Go back to before the rebase, with the branch as it was
        #[arg(long)]
        abort: bool,
        /// Say in an editor what is done with each commit: pick, reword, edit, squash,
        /// fixup or drop, and in which order
        #[arg(short, long, conflicts_with_all = ["proceed", "skip", "abort"])]
        interactive: bool,
        /// Put the commits after this commit instead of after UPSTREAM
        #[arg(long, value_name = "NEWBASE", conflicts_with_all = ["proceed", "skip", "abort"])]
        onto: Option<String>,
        /// What leads to it stays where it is [default: the branch that this one follows]
        #[arg(value_name = "UPSTREAM", conflicts_with_all = ["proceed", "skip", "abort"])]
        upstream: Option<String>,
        /// Switch to this branch first
        #[arg(value_name = "BRANCH")]
        branch: Option<String>,
    },
    /// Put aside what is not committed, and bring it back later
    #[command(
        args_conflicts_with_subcommands = true,
        long_about = "Put aside what is not committed, and bring it back later.\n\nWithout a command, or with `push`, what the index and the tracked working files hold beside the last commit is stored, and both are made what the commit has. `pop` brings the newest entry back and drops it, `apply` keeps it. STASH is `stash@{N}` or N, and 0 is the newest.\n\nAn entry is brought back by file. If a file changed in the stash and in the commits since, nothing is applied: `dvn stash branch NAME` goes on where the stash was made."
    )]
    Stash {
        #[command(subcommand)]
        command: Option<StashCommand>,
        /// What the entry is, for the list
        #[arg(short, long, value_name = "TEXT")]
        message: Option<String>,
        /// Also the files that are not tracked and not ignored
        #[arg(short = 'u', long)]
        include_untracked: bool,
        /// Ask for each changed file whether to put it aside
        #[arg(short, long)]
        patch: bool,
    },
    /// List where HEAD was, the newest first
    #[command(
        long_about = "List where HEAD was, the newest first.\n\nEvery commit, switch, reset, merge, cherry-pick and rebase moves HEAD, and each move is written down. `HEAD@{N}` is a revision: the commit that HEAD was at N moves ago. A commit that no branch leads to any more stays in the repository while an entry names it, so `dvn reset --hard HEAD@{1}` undoes the last move. `dvn reflog BRANCH` lists where a branch was, and `BRANCH@{N}` is the commit that it was at N moves ago.\n\n`dvn gc` lets entries go that are older than 90 days, or than 30 days if the commit of HEAD does not come from theirs. A repository that follows Git keeps no reflog: Git's own says where the project was."
    )]
    Reflog {
        #[command(subcommand)]
        command: Option<ReflogCommand>,
        /// How many entries to list [default: all]
        #[arg(short = 'n', long = "max-count", value_name = "N")]
        limit: Option<u64>,
        /// A branch of this repository, for where it was [default: HEAD]
        #[arg(value_name = "BRANCH")]
        name: Option<String>,
    },
    /// List the repositories that this one exchanges commits with, or name one
    Remote {
        /// Show the address of each
        #[arg(short, long)]
        verbose: bool,
        #[command(subcommand)]
        command: Option<RemoteCommand>,
    },
    /// Bring the commits of a remote, and note where its branches are
    #[command(
        long_about = "Bring the commits of a remote, and note where its branches are.\n\nEvery commit that a branch of the remote leads to and that is not here is copied, with its files, and each chunk is checked against its ID. Then `REMOTE/BRANCH` names where each branch of the remote is, for all of them in one step. No working file and no branch of this repository changes: `dvn merge REMOTE/BRANCH` or `dvn pull` does that.\n\nWithout REMOTE it is the remote that the branch of HEAD follows, or `origin`.\n\nWith dvn.lock, fetch the data histories and merge branches in Git. Use `dvn checkout --lock` to put the files in place."
    )]
    Fetch {
        /// Fetch from every remote
        #[arg(long, conflicts_with = "remote")]
        all: bool,
        /// Drop the names of branches that the remote no longer has
        #[arg(short, long)]
        prune: bool,
        /// The remote [default: the one that the branch follows, or origin]
        #[arg(value_name = "REMOTE")]
        remote: Option<String>,
    },
    /// Fetch and fast-forward this branch, or rebase it with --rebase
    #[command(
        long_about = "Fetch the branch this one follows, or the branch named on the command line.\n\nA pull moves the branch forward when it can. If both branches have new commits, choose `dvn pull --rebase` to replay yours or `dvn merge origin/main` to merge the fetched branch."
    )]
    Pull {
        /// Only move the branch forward, and refuse if that takes a new commit
        #[arg(long)]
        ff_only: bool,
        /// Put the commits of this branch after those that come, instead of merging
        #[arg(short, long, conflicts_with = "ff_only")]
        rebase: bool,
        /// Fetch from every remote first
        #[arg(long)]
        all: bool,
        /// The remote [default: the one that the branch follows]
        #[arg(value_name = "REMOTE")]
        remote: Option<String>,
        /// The branch there to merge [default: the one that the branch follows]
        #[arg(value_name = "BRANCH")]
        branch: Option<String>,
    },
    /// Send the commits of a branch to a remote, and move the branch there
    #[command(
        long_about = "Send the commits of a branch to a remote, and move the branch there.\n\nThe branch there moves only forward: if it has commits that are not here, the push stops. Fetch and review the incoming branch before merging it. A branch that the other repository has its working files on is not moved either, so push to a bare repository.\n\nWithout names it is the branch of HEAD and the branch that it follows. `dvn push -u REMOTE BRANCH` sends a branch for the first time and lets it follow.\n\nWith dvn.lock, `dvn push [REMOTE]` sends the current Git branch's data history to a bare repository. Earlier files, messages and both sides of merges go with it. Fetch with dvn and merge in Git."
    )]
    Push {
        /// Let the branch follow the one that it is pushed to
        #[arg(short = 'u', long)]
        set_upstream: bool,
        /// Move the branch there even if that drops commits, and replace tags
        #[arg(short, long)]
        force: bool,
        /// Send every tag as well
        #[arg(long)]
        tags: bool,
        /// Send every branch
        #[arg(long, conflicts_with_all = ["branch", "delete"])]
        all: bool,
        /// Remove the branch at the remote
        #[arg(short, long, requires = "branch", conflicts_with_all = ["set_upstream", "tags"])]
        delete: bool,
        /// The remote [default: the one that the branch follows]
        #[arg(value_name = "REMOTE")]
        remote: Option<String>,
        /// The branch to send [default: the branch of HEAD]
        #[arg(value_name = "BRANCH")]
        branch: Option<String>,
    },
    /// Show or set who makes the commits of this repository
    #[command(
        long_about = "Show or set who makes the commits of this repository.\n\n`dvn config user.name \"Ada Lovelace\"` and `dvn config user.email ada@example.org` set it, `dvn config user.name` shows it, and `--unset` takes it away. Without it, the author is the one that Git has, as before. The variable DVN_AUTHOR comes before both.\n\n`--list` shows every setting under the name that Git has for it: the remotes, and which branch follows which."
    )]
    Config {
        /// Take the setting away
        #[arg(long, requires = "key", conflicts_with = "value")]
        unset: bool,
        /// List every setting
        #[arg(short, long, conflicts_with_all = ["key", "value"])]
        list: bool,
        /// user.name or user.email
        #[arg(value_name = "KEY", required_unless_present = "list")]
        key: Option<String>,
        /// The new value. Without it, the setting is shown
        #[arg(value_name = "VALUE")]
        value: Option<String>,
    },
    /// Check every stored byte
    #[command(name = "fsck", alias = "verify")]
    Verify {
        /// Restore damaged records from matching bytes in working files
        #[arg(long)]
        repair: bool,
        /// Ask this remote for chunks that working files cannot supply
        #[arg(long, requires = "repair", value_name = "REMOTE")]
        from: Option<String>,
    },
    /// Finish or undo a checkout that was interrupted
    Recover,
    /// Remove what is no longer needed
    Gc {
        /// Only say what would be removed
        #[arg(long)]
        dry_run: bool,
    },
    /// Take old versions of files out of the history for good
    #[command(
        long_about = "Remove old versions of these files from the history for good. The current commit, local branch tips, staged files and dvn.lock keep their content. Tags and stashes do not protect it.\n\nCommit the file as it should stay, or take it out with `dvn rm --cached` and commit. Then preview what would go, including copies under other names and in the stash. Commits keep their IDs and the names and sizes of the files.\n\nWithout --force this only lists what would be forgotten. The working files are never touched."
    )]
    Forget {
        /// Do it. Without this, only say what would be forgotten
        #[arg(long)]
        force: bool,
        /// Files and folders whose old versions go
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<String>,
    },
    /// Write what a web server needs to give this repository out, as in Git
    #[command(
        long_about = "Write what a web server needs to give this repository out, as in Git.\n\nA repository can be cloned and fetched from over HTTPS wherever a web server gives out its files: `dvn clone https://HOST/PATH`. Such a server lists no folder, so the tags are also in one file with a fixed name, `info/tags`. dvn keeps that file by itself whenever a tag or a branch changes, and this command writes it for a repository whose tags a dvn from before 0.6 has changed. It prints nothing."
    )]
    UpdateServerInfo,
}
#[derive(Subcommand)]
enum StashCommand {
    /// Put aside what is not committed [default]
    Push {
        /// What the entry is, for the list
        #[arg(short, long, value_name = "TEXT")]
        message: Option<String>,
        /// Also the files that are not tracked and not ignored
        #[arg(short = 'u', long)]
        include_untracked: bool,
        /// Ask for each changed file whether to put it aside
        #[arg(short, long, conflicts_with = "paths")]
        patch: bool,
        /// Only these files and folders. All else stays as it is
        #[arg(value_name = "PATH")]
        paths: Vec<String>,
    },
    /// List what is stashed, the newest first
    List,
    /// Show what an entry changed
    Show {
        #[arg(value_name = "STASH")]
        stash: Option<String>,
    },
    /// Bring an entry back and drop it
    Pop {
        /// Stage again what was staged
        #[arg(long)]
        index: bool,
        #[arg(value_name = "STASH")]
        stash: Option<String>,
    },
    /// Bring an entry back and keep it
    Apply {
        /// Stage again what was staged
        #[arg(long)]
        index: bool,
        #[arg(value_name = "STASH")]
        stash: Option<String>,
    },
    /// Let an entry go
    Drop {
        #[arg(value_name = "STASH")]
        stash: Option<String>,
    },
    /// Let every entry go
    Clear,
    /// Start a branch where an entry was made, and bring the entry back there
    Branch {
        #[arg(value_name = "NAME")]
        name: String,
        #[arg(value_name = "STASH")]
        stash: Option<String>,
    },
}
#[derive(Subcommand)]
enum ReflogCommand {
    /// List where HEAD was, or a branch [default]
    Show {
        #[arg(value_name = "BRANCH")]
        name: Option<String>,
    },
    /// Let entries go, so that gc can remove the commits that only they keep
    Expire {
        /// How old an entry has to be: now, or a number of days as 30.days.ago [default: as gc does it]
        #[arg(long, value_name = "TIME")]
        expire: Option<String>,
        /// Accepted as in Git. The reflogs of HEAD and of every branch are always taken together
        #[arg(long)]
        all: bool,
    },
}
#[derive(Subcommand)]
enum RemoteCommand {
    /// Give the repository at PATH the name NAME
    Add {
        #[arg(value_name = "NAME")]
        name: String,
        /// A folder, ssh://HOST/PATH or HOST:PATH, or https://HOST/PATH
        #[arg(value_name = "PATH")]
        address: String,
    },
    /// Show the address of a remote
    GetUrl {
        #[arg(value_name = "NAME")]
        name: String,
    },
    /// Forget a remote and what is known of its branches. The repository itself stays
    #[command(alias = "rm")]
    Remove {
        #[arg(value_name = "NAME")]
        name: String,
    },
    /// Give a remote another name
    Rename {
        #[arg(value_name = "OLD")]
        old: String,
        #[arg(value_name = "NEW")]
        new: String,
    },
    /// Change the address of a remote
    SetUrl {
        #[arg(value_name = "NAME")]
        name: String,
        /// A folder, ssh://HOST/PATH or HOST:PATH, or https://HOST/PATH
        #[arg(value_name = "PATH")]
        address: String,
    },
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
    /// Compare what is staged with the last commit, or with the one commit given
    #[arg(long, visible_alias = "cached", conflicts_with_all = ["files", "lock"])]
    staged: bool,
    /// In a merge, compare the unmerged working files with what this branch has
    #[arg(long, conflicts_with_all = ["files", "lock", "staged", "revs", "theirs", "base"])]
    ours: bool,
    /// In a merge, compare them with what the other side has
    #[arg(long, conflicts_with_all = ["files", "lock", "staged", "revs", "base"])]
    theirs: bool,
    /// In a merge, compare them with what both sides started from
    #[arg(long, conflicts_with_all = ["files", "lock", "staged", "revs"])]
    base: bool,
    /// Compare these two files on the disk instead. This needs no repository
    #[arg(long = "no-index", alias = "files", num_args = 2, value_names = ["OLD", "NEW"], conflicts_with_all = ["revs", "paths"])]
    files: Option<Vec<PathBuf>>,
    /// Compare the data that two versions of dvn.lock name. /dev/null stands for no data
    #[arg(long, num_args = 2, value_names = ["OLD", "NEW"], conflicts_with_all = ["revs", "files"])]
    lock: Option<Vec<PathBuf>>,
    /// Compare A and B with A..B, or their merge base and B with A...B. One revision
    /// compares with the working files. Two REV:PATH names compare files [default: what
    /// is staged, and with dvn git on the lock]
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
/// Ask for each changed path whether it is put aside, as
/// `git stash -p` asks for each hunk. The answers are lines of the standard input.
fn choose(repo: &Repo, untracked: bool) -> Result<Vec<String>> {
    let status = repo.status(true)?;
    let mut names = std::collections::BTreeMap::new();
    for (path, state) in status.files {
        if state != dvn_core::FileState::Unchanged {
            names.insert(path, state.name());
        }
    }
    // The working file may be back to HEAD while the index holds an edit.
    for (path, _) in status.staged {
        names.entry(path).or_insert("staged");
    }
    // Ask about untracked files last. After rm --cached the same name
    // stands for a staged removal and a working file, taken together.
    let mut loose = Vec::new();
    if untracked {
        for path in status.untracked {
            match names.get_mut(&path) {
                Some(state) => *state = "removed, untracked",
                None => loose.push((path, "untracked")),
            }
        }
    }
    let mut chosen = Vec::new();
    let mut lines = io::stdin().lines();
    let mut all = false;
    for (path, state) in names.into_iter().chain(loose) {
        if all {
            chosen.push(path);
            continue;
        }
        loop {
            eprint!("Stash {path} ({state}) [y,n,q,a,d,?]? ");
            let _ = io::stderr().flush();
            let answer = match lines.next() {
                Some(line) => line?,
                // No more answers: what was said until here stands.
                None => return Ok(chosen),
            };
            match answer.trim() {
                "y" => chosen.push(path),
                "n" => {}
                "q" | "d" => return Ok(chosen),
                "a" => {
                    all = true;
                    chosen.push(path)
                }
                _ => {
                    eprintln!(
                        "y - stash this file\nn - do not stash this file\nq - quit; stash what was chosen\na - stash this file and all that follow\nd - do not stash this file or any that follow"
                    );
                    continue;
                }
            }
            break;
        }
    }
    Ok(chosen)
}
/// Which entry of the stash a word names: `stash@{N}` or N, and the newest without one.
fn stashed(word: Option<&str>) -> Result<u64> {
    let Some(word) = word else {
        return Ok(0);
    };
    let inner = word
        .strip_prefix("stash@{")
        .and_then(|rest| rest.strip_suffix('}'));
    let digits = inner.unwrap_or(word);
    let number = digits
        .parse::<u64>()
        .ok()
        .filter(|_| !digits.starts_with('+'));
    number.ok_or_else(|| {
        Error::invalid(format!(
            "{word} is no entry of the stash. Expected stash@{{N}} or N"
        ))
        .named("unknown-revision")
        .next("list what is stashed", "dvn stash list")
    })
}
fn follows_git(why: &str) -> Error {
    Error::invalid(format!("this repository follows Git: {why}")).named("follows-git")
}
/// A commit can succeed and still leave the work of a script off the branch or out
/// of the history altogether. Say so while the person can still put it right.
fn commit_advice(repo: &Repo, done: &dvn_core::Committed, all: bool, json: bool) {
    if done.head.as_ref().is_some_and(|head| head.branch.is_none()) {
        let e = Error::invalid(format!(
            "HEAD is detached at {}, on no branch",
            &done.id[..12]
        ))
        .named("detached-head");
        let e = match repo.sequencing() {
            Some(_) => e.next("see what is under way", "dvn status"),
            None => e.next("keep the work on a new branch", "dvn switch -c NAME"),
        };
        git::warn(&e, json)
    }
    // Also catch a first commit of no files. A failure to list files after
    // publication cannot make the commit fail.
    if all && (!done.new || done.added + done.modified + done.removed == 0) {
        let (files, status) = match done.head {
            Some(_) => (repo.untracked(), "dvn status -s"),
            None => (git::untracked(repo), "git status -s"),
        };
        match files {
            Ok(files) if !files.is_empty() => {
                let names = answer::some(&files);
                let e = Error::invalid(format!("-a takes only tracked files. Left out: {names}"))
                    .named("untracked-files")
                    .next("see what is untracked", status)
                    .next("stage a new file", "dvn add -- PATH");
                git::warn(&e, json)
            }
            Err(e) => git::warn(&e, json),
            _ => {}
        }
    }
}
/// The names of files and folders, where the top folder of the repository is the empty
/// name and stands for every file.
fn specs(repo: &Repo, cwd: &Path, raw: &[String]) -> Result<Vec<String>> {
    raw.iter().map(|s| repo.pathspec(cwd, s)).collect()
}

fn history_paths(repo: &Repo, cwd: &Path, raw: &[String]) -> Result<Vec<String>> {
    let mut names = specs(repo, cwd, raw)?;
    if names.iter().any(String::is_empty) {
        names.clear();
    }
    Ok(names)
}
/// A lock from Git is independent of both the working lock and local history.
/// For the working lock let the repository, if any, report what it holds too.
fn check_against<'a>(
    cwd: &'a Path,
    lock: bool,
    rev: Option<&str>,
) -> Result<Option<(&'a Path, Lock)>> {
    if let Some(rev) = rev {
        let rev = rev
            .strip_prefix("git:")
            .ok_or_else(|| Error::invalid("give the Git revision of the lock, such as git:HEAD"))?;
        let folder = cwd
            .ancestors()
            .find(|dir| {
                dir.join(".dvn").is_dir()
                    || dir.join(Lock::NAME).is_file()
                    || dir.join(".git").exists()
            })
            .unwrap_or(cwd);
        return Ok(Some((folder, git::lock_at(folder, rev)?)));
    }
    if lock {
        for folder in cwd.ancestors() {
            if folder.join(".dvn").is_dir() {
                break;
            }
            let path = folder.join(Lock::NAME);
            if path.is_file() {
                return Ok(Some((folder, Lock::read(&path)?)));
            }
        }
    }
    Ok(None)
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
    let mut command = cli.command;
    if let Command::Status {
        lock,
        exit_code: true,
        ..
    } = &mut command
    {
        *lock = true;
    }
    // What most commands answer: text for a person, or JSON.
    let say = |text: &dyn Fn(Paint) -> String, lines: &dyn Fn() -> String| -> Result<i32> {
        answer(anstream::ColorChoice::Auto, !json, |color, out| {
            let text = if json { lines() } else { text(Paint(color)) };
            Ok(out.write_all(text.as_bytes())?)
        })?;
        Ok(0)
    };
    // A folder that a service copies to other computers is no place for a history.
    let warn_synced = |place: &Path| {
        let place = place.canonicalize().unwrap_or_else(|_| place.to_path_buf());
        if let Some(service) = synced::service(&place, &|path| path.exists()) {
            let e = Error::invalid(format!("this folder is in {service}, and dvn is not tested in folders that a service copies to other computers. Such a service copies the history file by file, so another computer can hold it half written, and two computers that commit give it conflicting copies. Use the project from one computer at a time, let the copying finish in between, and keep a backup"))
                .named("synced-folder")
                .next("check the history after it was copied", "dvn fsck");
            git::warn(&e, json)
        }
    };
    if let Command::Init {
        bare,
        profile,
        storage,
        dir,
    } = command
    {
        let profile = match profile {
            Chunks::Fixed => Profile::Fixed,
            Chunks::Cdc => Profile::Gear,
        };
        let compact = matches!(storage, Storage::Compact);
        let place = match &dir {
            Some(dir) => cwd.join(dir),
            None => cwd.to_path_buf(),
        };
        let place = place.as_path();
        if bare {
            Repo::init_bare(place, profile, compact)?
        } else {
            if dir.is_some() {
                std::fs::create_dir_all(place)?
            }
            Repo::init_with_storage(place, profile, compact)?;
            git::shelter_or_warn(place, json);
            if git::linked(place) {
                let e = Error::invalid("this is a linked working tree of Git, and git worktree remove deletes it without asking, with the data and the history that dvn keeps here")
                    .named("history-at-risk")
                    .next("let Git refuse that", "git worktree lock .");
                git::warn(&e, json)
            }
        }
        warn_synced(place);
        let path = place.display().to_string();
        // Beside code in Git, the next step is the one that ties the two together.
        let next = match (bare, git::around(place)) {
            (true, _) => {
                "  a bare repository: it has no working files. To work with it: dvn clone PATH\n"
            }
            (false, true) => {
                "  this folder is in a Git repository. To tie the data to its commits: dvn git on\n"
            }
            (false, false) => "",
        };
        return say(
            &|paint| {
                let head = paint.head(Tone::Good, "initialised");
                format!("{head} {path}\n{}", paint.soft(next))
            },
            &|| {
                let mut end = json::end();
                end.text("path", &path);
                if bare {
                    end.flag("bare", true);
                }
                format!("{}\n", end.line())
            },
        );
    }
    let asked = match &command {
        Command::UploadPack { path } => Some((path, false)),
        Command::ReceivePack { path } => Some((path, true)),
        _ => None,
    };
    if let Command::HttpBackend = command {
        // The request is in the variables of CGI and on the input, and the answer is
        // bytes for the web server.
        let var = |name: &str| std::env::var(name).ok();
        dvn_core::http_backend(&var, io::stdin(), io::stdout(), limits)?;
        return Ok(0);
    }
    if let Some((path, write)) = asked {
        // The answers are bytes for the program at the other end, and nothing else is
        // written to them.
        dvn_core::answer_remote(path, write, io::stdin(), io::stdout(), limits)?;
        return Ok(0);
    }
    if let Command::Clone {
        bare,
        branch,
        source,
        dir,
    } = command
    {
        let (repo, done) = Repo::clone_from(
            &source,
            cwd,
            dir.as_deref(),
            bare,
            branch.as_deref(),
            limits,
        )?;
        let place = Path::new(&done.path);
        if !bare {
            git::shelter_or_warn(place, json)
        }
        warn_synced(place);
        drop(repo);
        return say(&|paint| done.painted(paint), &|| done.json());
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
        rev,
        lock,
        exit_code,
        ..
    } = &command
        && let Some((folder, lock)) = check_against(cwd, *lock, rev.as_deref())?
    {
        let status = answer::LockStatus {
            files: check_lock(folder, &lock, limits)?,
            tracked: None,
            remote: false,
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
    let command = match command {
        Command::Stash {
            command: Some(StashCommand::Show { stash }),
            ..
        } => {
            // What an entry changed is what its commit changed.
            let n = stashed(stash.as_deref())?;
            let args = ShowArgs {
                file: format!("stash@{{{n}}}"),
                rows: None,
                limit: None,
                columns: Vec::new(),
                sheet: None,
                full: false,
                table_id: false,
                width: None,
            };
            return match show_commit(&args, json, limits, cwd)? {
                Some(done) => Ok(done),
                None => {
                    open(cwd, false, limits, json)?.stash_revs(n)?;
                    Err(Error::invalid(format!("stash@{{{n}}} cannot be shown")))
                }
            };
        }
        Command::Show(args) => {
            // As in Git, a revision alone is its commit and what it changed. A file of
            // that name on the disk comes first, as it did before.
            let commit = !cwd.join(&args.file).exists() && git::split(&args.file).is_none();
            if commit && let Some(done) = show_commit(&args, json, limits, cwd)? {
                return Ok(done);
            }
            return show(args, json, limits, cwd);
        }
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
        Command::Forget { force, .. } => *force,
        Command::Tag { delete, name, .. } => delete.is_some() || name.is_some(),
        Command::Branch {
            names,
            upstream,
            unset_upstream,
            ..
        } => !names.is_empty() || upstream.is_some() || *unset_upstream,
        Command::Remote { command, .. } => {
            !matches!(command, None | Some(RemoteCommand::GetUrl { .. }))
        }
        Command::Config { value, unset, .. } => value.is_some() || *unset,
        Command::Reflog { command, .. } => matches!(command, Some(ReflogCommand::Expire { .. })),
        Command::Stash { command, .. } => !matches!(command, Some(StashCommand::List)),
        Command::Status { .. }
        | Command::Log { .. }
        | Command::Diff(_)
        | Command::SymbolicRef { .. }
        | Command::Verify { repair: false, .. } => false,
        _ => true,
    };
    // Two names of files without --files are a likely slip.
    let slip = match &command {
        Command::Diff(args) => match &args.revs[..] {
            [a, b] if cwd.join(a).is_file() && cwd.join(b).is_file() => {
                let (a, b) = (dvn_core::word(a), dvn_core::word(b));
                Some(format!("dvn diff --no-index {a} {b}"))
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
    match &command {
        Command::Commit { .. } | Command::Push { .. } | Command::Revert { .. } => {
            git::history(&mut repo, true)?
        }
        Command::Log { .. }
        | Command::Checkout { lock: false, .. }
        | Command::Tag { .. }
        | Command::Diff(_) => git::history(&mut repo, false)?,
        _ => {}
    }
    match command {
        Command::Init { .. }
        | Command::Clone { .. }
        | Command::UploadPack { .. }
        | Command::ReceivePack { .. }
        | Command::HttpBackend
        | Command::Show(_) => {
            unreachable!("they were done before")
        }
        Command::Remote { verbose, command } => {
            let Some(command) = command else {
                let all = repo.remotes();
                return say(
                    &|paint| {
                        let width = all.iter().map(|(name, _)| name.len()).max().unwrap_or(0);
                        let line = |(name, address): &(String, String)| match verbose {
                            true => {
                                format!("{}  {address}\n", paint.strong(&format!("{name:width$}")))
                            }
                            false => format!("{name}\n"),
                        };
                        all.iter().map(line).collect()
                    },
                    &|| {
                        let line = |(name, address): &(String, String)| {
                            let mut line = json::Object::new("remote");
                            line.text("name", name).text("address", address);
                            format!("{}\n", line.line())
                        };
                        let lines: String = all.iter().map(line).collect();
                        let mut end = json::end();
                        end.number("remotes", all.len() as u64);
                        format!("{lines}{}\n", end.line())
                    },
                );
            };
            if let RemoteCommand::GetUrl { name } = &command {
                let key = format!("remote.{name}.url");
                let Some(address) = repo.config_get(&key) else {
                    return Err(Error::invalid(format!("there is no remote {name}"))
                        .named("unknown-remote")
                        .next("list the remotes", "dvn remote -v"));
                };
                return say(&|_| format!("{address}\n"), &|| {
                    let mut end = json::end();
                    end.text("name", name).text("address", &address);
                    format!("{}\n", end.line())
                });
            }
            let (done, name) = match &command {
                RemoteCommand::GetUrl { .. } => unreachable!("it was answered above"),
                RemoteCommand::Add { name, address } => {
                    repo.remote_add(name, address, cwd)?;
                    ("added", name)
                }
                RemoteCommand::SetUrl { name, address } => {
                    repo.remote_set_url(name, address, cwd)?;
                    ("changed", name)
                }
                RemoteCommand::Remove { name } => {
                    repo.remote_remove(name)?;
                    ("removed", name)
                }
                RemoteCommand::Rename { old, new } => {
                    repo.remote_rename(old, new)?;
                    ("renamed", new)
                }
            };
            git::upgraded(&repo, json);
            let address = repo.config_get(&format!("remote.{name}.url"));
            say(
                &|paint| {
                    let head = paint.head(Tone::Good, done);
                    let name = paint.strong(name);
                    match (&command, &address) {
                        (RemoteCommand::Rename { old, .. }, _) => {
                            format!("{head} {old} to {name}\n")
                        }
                        (_, Some(address)) => format!("{head} {name}: {address}\n"),
                        (_, None) => format!("{head} {name}\n"),
                    }
                },
                &|| {
                    let mut end = json::end();
                    end.text("done", done).text("name", name);
                    if let RemoteCommand::Rename { old, .. } = &command {
                        end.text("old", old);
                    }
                    if let Some(address) = &address {
                        end.text("address", address);
                    }
                    format!("{}\n", end.line())
                },
            )
        }
        Command::Fetch { all, prune, remote } => {
            let names: Vec<Option<String>> = match all {
                true => repo
                    .remotes()
                    .into_iter()
                    .map(|(name, _)| Some(name))
                    .collect(),
                false => vec![remote],
            };
            if names.is_empty() {
                // The error that says how to name one.
                repo.fetch(None, prune)?;
            }
            let mut done = Vec::new();
            for name in &names {
                done.push(repo.fetch(name.as_deref(), prune)?)
            }
            git::upgraded(&repo, json);
            say(
                &|paint| done.iter().map(|one| one.painted(paint)).collect(),
                &|| done.iter().map(|one| one.json()).collect(),
            )
        }
        Command::Pull {
            ff_only: _,
            rebase,
            all,
            remote,
            branch,
        } => {
            if repo.lock().is_some() {
                return Err(follows_git("Git merges the code and dvn.lock")
                    .next("bring the data of the lock", "dvn fetch")
                    .next("put the files in place", "dvn checkout --lock"));
            }
            let (remote, branch) = repo.pull_target(remote.as_deref(), branch.as_deref())?;
            let (remote, branch) = (Some(remote.as_str()), Some(branch.as_str()));
            if all {
                for (name, _) in repo.remotes() {
                    if Some(name.as_str()) != remote {
                        repo.fetch(Some(&name), false)?;
                    }
                }
            }
            if rebase {
                let (fetched, _, done) = repo.pull_rebase(remote, branch)?;
                git::upgraded(&repo, json);
                say(
                    &|paint| fetched.painted(paint) + &done.painted(paint),
                    &|| {
                        // The one last line of the answer is that of the rebase.
                        let lines = fetched.json();
                        let lines: Vec<&str> = lines.lines().collect();
                        let first = &lines[..lines.len().saturating_sub(1)];
                        let first: String = first.iter().map(|line| format!("{line}\n")).collect();
                        first + &done.json()
                    },
                )?;
                return Ok(i32::from(done.end == dvn_core::SequenceEnd::Stopped));
            }
            git::notes_later(&mut repo);
            let done = repo.pull(remote, branch, true)?;
            git::upgraded(&repo, json);
            say(&|paint| done.painted(paint), &|| done.json())?;
            Ok(match done.merged.end {
                dvn_core::MergeEnd::Conflicts => 1,
                _ => 0,
            })
        }
        Command::Push {
            set_upstream,
            force,
            tags,
            all,
            delete,
            remote,
            branch,
        } => {
            let options = dvn_core::PushOptions::new(set_upstream, force, tags, delete);
            if repo.lock().is_some() {
                if all {
                    return Err(follows_git("send the current branch with dvn push"));
                }
                let committed = match git::lock_at(repo.root(), "HEAD") {
                    Ok(lock) => Some(lock),
                    Err(e) if e.name == "unknown-revision" => None,
                    Err(e) => return Err(e),
                };
                repo.check_push_branch(committed.as_ref())?;
            }
            if all {
                let mut done = Vec::new();
                for branch in repo.branches(false)? {
                    done.push(repo.push(remote.as_deref(), Some(&branch.name), options)?)
                }
                git::upgraded(&repo, json);
                return say(
                    &|paint| done.iter().map(|one| one.painted(paint)).collect(),
                    &|| {
                        let mut out = String::new();
                        for one in &done {
                            let mut line = json::Object::new("pushed");
                            line.text("branch", &one.branch)
                                .text("change", one.how.name());
                            out += &(line.line() + "\n");
                        }
                        let mut end = json::end();
                        end.number("branches", done.len() as u64);
                        out + &end.line() + "\n"
                    },
                );
            }
            let done = repo.push(remote.as_deref(), branch.as_deref(), options)?;
            git::upgraded(&repo, json);
            say(&|paint| done.painted(paint), &|| done.json())
        }
        Command::Config {
            unset,
            list,
            key,
            value,
        } => {
            if list {
                let all = repo.config_list();
                return say(
                    &|_| {
                        all.iter()
                            .map(|(key, value)| format!("{key}={value}\n"))
                            .collect()
                    },
                    &|| {
                        let line = |(key, value): &(String, String)| {
                            let mut line = json::Object::new("config");
                            line.text("key", key).text("value", value);
                            format!("{}\n", line.line())
                        };
                        let lines: String = all.iter().map(line).collect();
                        let mut end = json::end();
                        end.number("settings", all.len() as u64);
                        format!("{lines}{}\n", end.line())
                    },
                );
            }
            let key = key.unwrap_or_default();
            let end = |value: Option<&str>| {
                let mut end = json::end();
                end.text("key", &key);
                match value {
                    Some(value) => end.text("value", value),
                    None => end.raw("value", "null"),
                };
                format!("{}\n", end.line())
            };
            if value.is_some() || unset {
                repo.config_set(&key, value.as_deref())?;
                git::upgraded(&repo, json);
                let now = repo.config_get(&key);
                return say(
                    &|paint| match &now {
                        Some(value) => {
                            format!("{} {key}: {value}\n", paint.head(Tone::Good, "set"))
                        }
                        None => format!("{} {key}\n", paint.head(Tone::Good, "unset")),
                    },
                    &|| end(now.as_deref()),
                );
            }
            // As in Git: a setting that is not set shows as nothing, and the exit code says so.
            let now = repo.config_get(&key);
            say(
                &|_| now.iter().map(|value| format!("{value}\n")).collect(),
                &|| end(now.as_deref()),
            )?;
            Ok(i32::from(now.is_none()))
        }
        Command::Add {
            all,
            update,
            force,
            paths,
        } => {
            if repo.indexing()? {
                let options = AddOptions::new(all, update, force);
                let done =
                    repo.add(
                        cwd,
                        &paths,
                        options,
                        |_| std::ops::ControlFlow::Continue(()),
                    )?;
                git::upgraded(&repo, json);
                return say(&|paint| done.painted(paint), &|| done.json());
            }
            if all || update || force {
                return Err(follows_git(
                    "dvn add takes the names of files and tracks them",
                ));
            }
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
        Command::Rm {
            cached,
            force,
            recursive,
            paths: raw,
        } => {
            if repo.indexing()? {
                let done = repo.remove(&specs(&repo, cwd, &raw)?, cached, force, recursive)?;
                git::upgraded(&repo, json);
                return say(&|paint| answer::removed(&done, cached, paint), &|| {
                    done.json(false)
                });
            }
            if !cached || force || recursive {
                return Err(follows_git(
                    "dvn deletes no files and takes each by its name: dvn rm --cached -- PATH",
                ));
            }
            let files = paths(&repo, cwd, &raw)?;
            let done = repo.track(&files, false)?;
            git::include(&repo, &files).unwrap_or_else(|e| git::warn(&e, json));
            say(&|paint| done.painted(false, paint), &|| done.json(false))
        }
        Command::Status {
            limit,
            lock: true,
            exit_code,
            ..
        } => {
            // A lock is used to verify a citation. Give the same answer as a
            // reader with just the files and the lock, even with cached hints.
            let status = answer::LockStatus {
                files: repo.lock_status(true)?,
                tracked: Some(repo.tracked()),
                remote: !repo.remotes().is_empty(),
            };
            let lock = repo.lock().cloned().unwrap_or_default();
            say(&|paint| status.text(&lock, limit, paint), &|| {
                status.json(&lock)
            })?;
            Ok(i32::from(exit_code && status.different() != 0))
        }
        Command::Status {
            exact,
            limit,
            short,
            branch,
            ..
        } => {
            let status = repo.status(exact)?;
            say(
                &|paint| match short {
                    true if branch => answer::status_branch(&status) + &status.short(),
                    true => status.short(),
                    false => status.painted(limit, paint),
                },
                &|| status.json(),
            )
        }
        Command::Commit {
            all,
            message,
            amend,
            device,
            paths: raw,
            ..
        } => {
            let files = paths(&repo, cwd, &raw)?;
            if all && !files.is_empty() {
                return Err(Error::invalid(
                    "-a takes every tracked file, so it goes without names of files",
                ));
            }
            let replaced = match amend {
                true => Some(repo.amend()?),
                false => None,
            };
            let message = match (message, &replaced) {
                (Some(message), _) => message,
                (None, Some((_, old))) => old.clone(),
                (None, None) => return Err(Error::invalid("a commit needs a message: -m TEXT")),
            };
            let replaced = replaced.map(|(id, _)| id);
            if !all && files.is_empty() && repo.indexing()? {
                git::notes_later(&mut repo);
                let mut done = repo.commit_staged(&message)?;
                done.amended = replaced;
                git::upgraded(&repo, json);
                commit_advice(&repo, &done, false, json);
                return say(&|paint| done.painted(paint), &|| done.json());
            }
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
            let mut done = repo.commit_files(&message, &files, |p| {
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
            done.amended = replaced;
            git::upgraded(&repo, json);
            commit_advice(&repo, &done, all, json);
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
        Command::SymbolicRef { short, quiet, .. } => {
            let branch = match repo.symbolic_head() {
                Ok(branch) => branch,
                Err(e) if quiet && e.name == "detached-head" => {
                    if json {
                        say(&|_| String::new(), &|| {
                            json::end().raw("branch", "null").line() + "\n"
                        })?;
                    }
                    return Ok(1);
                }
                Err(e) => return Err(e),
            };
            say(
                &|_| match short {
                    true => format!("{branch}\n"),
                    false => format!("refs/heads/{branch}\n"),
                },
                &|| json::end().text("branch", branch).line() + "\n",
            )
        }
        Command::Branch {
            delete,
            force_delete,
            rename,
            all,
            upstream,
            unset_upstream,
            names,
            ..
        } => {
            let usage = |why: &str| Err(Error::invalid(why));
            if upstream.is_some() || unset_upstream {
                let name = match &names[..] {
                    [] => None,
                    [name] => Some(&name[..]),
                    _ => return usage("name one branch: dvn branch -u REMOTE/BRANCH [NAME]"),
                };
                let branch = repo.set_upstream(name, upstream.as_deref())?;
                git::upgraded(&repo, json);
                return say(
                    &|paint| {
                        let name = paint.strong(&branch);
                        match &upstream {
                            Some(upstream) => format!("{name} now follows {upstream}\n"),
                            None => format!("{name} follows no branch any more\n"),
                        }
                    },
                    &|| {
                        let mut end = json::end();
                        end.text("done", "follows").text("branch", &branch);
                        match &upstream {
                            Some(upstream) => end.text("upstream", upstream),
                            None => end.raw("upstream", "null"),
                        };
                        format!("{}\n", end.line())
                    },
                );
            }
            let (done, branch) = match (delete || force_delete, rename, &names[..]) {
                (false, false, []) => {
                    let (list, head) = (repo.branches(all)?, repo.head());
                    return say(&|paint| answer::branches(&list, &head, paint), &|| {
                        answer::branches_json(&list, &head)
                    });
                }
                (true, _, [name]) => ("deleted", repo.branch_delete(name, force_delete)?),
                (true, ..) => return usage("name the one branch to delete: dvn branch -d NAME"),
                (_, true, [new]) => ("renamed", repo.branch_rename(None, new)?),
                (_, true, [old, new]) => ("renamed", repo.branch_rename(Some(old), new)?),
                (_, true, _) => return usage("give the new name: dvn branch -m [OLD] NEW"),
                (_, _, [name]) => ("created", repo.branch(name, None)?),
                (_, _, [name, rev]) => ("created", repo.branch(name, Some(rev))?),
                _ => {
                    return usage(
                        "a new branch takes a name and one revision: dvn branch NAME [REV]",
                    );
                }
            };
            git::upgraded(&repo, json);
            say(&|paint| answer::branched(&branch, done, paint), &|| {
                answer::branched_json(&branch, done)
            })
        }
        Command::Switch {
            create,
            detach,
            discard_changes,
            target,
        } => {
            // As in Git, - is where HEAD was before.
            let (detach, target) = match target.as_deref() {
                Some("-") => {
                    let before = repo.previous()?.ok_or_else(|| {
                        Error::invalid("HEAD was nowhere else before, so - names nothing")
                            .named("unknown-revision")
                            .next("list the branches", "dvn branch")
                    })?;
                    let commit =
                        before.len() == 64 && before.bytes().all(|b| b.is_ascii_hexdigit());
                    (detach || (commit && create.is_none()), Some(before))
                }
                _ => (detach, target),
            };
            let start = match (&create, detach, &target) {
                (Some(name), _, rev) => Start::New(name, rev.as_deref()),
                (None, true, Some(rev)) => Start::Detached(rev),
                (None, false, Some(name)) => Start::Branch(name),
                (None, true, None) => Start::Detached("HEAD"),
                (None, false, None) => {
                    return Err(Error::invalid("name the branch to go to: dvn switch NAME")
                        .next("list the branches", "dvn branch"));
                }
            };
            let done = repo.switch_to(start, discard_changes)?;
            git::upgraded(&repo, json);
            say(&|paint| done.painted(paint), &|| done.json())
        }
        Command::Restore {
            source,
            staged,
            worktree,
            ours,
            theirs,
            paths: raw,
        } => {
            let names = specs(&repo, cwd, &raw)?;
            if ours || theirs {
                let side = match ours {
                    true => dvn_core::OURS_REV,
                    false => dvn_core::THEIRS_REV,
                };
                let done = repo.restore_side(side, &names)?;
                return say(&|paint| done.painted(paint), &|| done.json());
            }
            if let Some(rev) = &source {
                git::name(&mut repo, [&rev[..]])?;
            }
            if !repo.indexing()? {
                if staged {
                    return Err(follows_git(
                        "to take a file out of the next commit of Git: git restore --staged PATH",
                    ));
                }
                let rev = source.unwrap_or_else(|| "HEAD".into());
                let done = repo.restore_from(&rev, &names, true)?;
                return say(&|paint| done.painted(paint), &|| done.json());
            }
            if staged && !worktree {
                let done = repo.unstage(source.as_deref(), &names)?;
                git::upgraded(&repo, json);
                return say(&|paint| dvn_core::unstaged(&done, paint), &|| {
                    dvn_core::unstaged_json(&done)
                });
            }
            let done = match staged {
                true => repo.restore_from(source.as_deref().unwrap_or("HEAD"), &names, true)?,
                false => repo.restore_worktree(source.as_deref(), &names)?,
            };
            git::upgraded(&repo, json);
            say(&|paint| done.painted(paint), &|| done.json())
        }
        Command::Merge {
            ff_only,
            no_ff,
            proceed,
            abort,
            message,
            name,
        } => {
            if !repo.indexing()? {
                return Err(follows_git(
                    "git merge merges the branches of the project, and dvn.lock with them",
                ));
            }
            if proceed {
                git::notes_later(&mut repo);
                let done = repo.merge_continue()?;
                git::upgraded(&repo, json);
                return say(&|paint| done.painted(paint), &|| done.json());
            }
            let done = match (abort, &name) {
                (true, _) => repo.merge_abort()?,
                (false, Some(name)) => {
                    git::notes_later(&mut repo);
                    let options = dvn_core::MergeOptions::new(ff_only, no_ff);
                    repo.merge(name, options, message.as_deref())?
                }
                (false, None) => return Err(Error::invalid("name what to merge")),
            };
            git::upgraded(&repo, json);
            say(&|paint| done.painted(paint), &|| done.json())?;
            // As in Git: a merge that waits for the person is no success yet.
            Ok(match done.end {
                dvn_core::MergeEnd::Conflicts => 1,
                _ => 0,
            })
        }
        Command::Reset {
            soft,
            hard,
            rev,
            paths: raw,
            ..
        } => {
            if !raw.is_empty() {
                if soft || hard {
                    return Err(Error::invalid(
                        "with names of files, reset changes only the index: leave out --soft and --hard",
                    ));
                }
                if !repo.indexing()? {
                    return Err(follows_git("to do this in Git: git reset -- PATH"));
                }
                let done = repo.unstage(rev.as_deref(), &specs(&repo, cwd, &raw)?)?;
                git::upgraded(&repo, json);
                return say(&|paint| dvn_core::unstaged(&done, paint), &|| {
                    dvn_core::unstaged_json(&done)
                });
            }
            let mode = match (soft, hard) {
                (true, _) => Reset::Soft,
                (_, true) => Reset::Hard,
                _ => Reset::Mixed,
            };
            let done = repo.reset(mode, rev.as_deref())?;
            git::upgraded(&repo, json);
            say(&|paint| done.painted(paint), &|| done.json())
        }
        Command::Log {
            limit,
            oneline,
            graph,
            key,
            columns,
            sheet,
            rev,
            paths: raw,
        } => {
            let limit = limit.or((!json).then_some(20));
            let paths = history_paths(&repo, cwd, &raw)?;
            if let Some(rev) = &rev {
                match dvn_core::RevisionRange::parse(rev) {
                    Some(range) => git::name_commits(&mut repo, [range.from, range.to])?,
                    None => git::name_commits(&mut repo, [rev.as_str()])?,
                }
            }
            // Beside each commit, the branches and tags of Git that use its data. Without
            // them the log is still whole.
            let tips = match repo.lock() {
                Some(_) => git::tips(&repo).unwrap_or_default(),
                None => Vec::new(),
            };
            let key = flat(key);
            let row = (!key.is_empty()).then(|| {
                let mut opts = ShowOptions::default();
                opts.columns = flat(columns);
                opts.sheet = sheet;
                (key.as_slice(), opts)
            });
            let log = match limit {
                Some(n) if oneline && !json && row.is_none() => {
                    repo.log_page(rev.as_deref(), n, &paths, &tips, graph)?
                }
                _ => {
                    repo.log_matching(rev.as_deref(), limit, &paths, &tips, row, graph && !json)?
                }
            };
            say(
                &|paint| match oneline {
                    _ if log.all == 0 && !key.is_empty() => "no changes for this key\n".into(),
                    _ if log.all == 0 && rev.as_ref().is_some_and(|r| r.contains("..")) => {
                        "no commits in this range\n".into()
                    }
                    true => log.oneline(paint),
                    false => log.painted(paint),
                },
                &|| log.json(),
            )
        }
        Command::Tag {
            delete, name, rev, ..
        } => {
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
            repo.nothing_staged()?;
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
        Command::Verify { repair, from } => {
            let checked = match from {
                Some(name) => repo.repair_from(&name),
                None if repair => repo.repair(),
                None => repo.verify(),
            };
            match checked {
                Ok(done) => say(&|paint| done.painted(paint), &|| done.json()),
                Err(e) if e.code == 4 => {
                    // The answer is what is lost, and the error says why.
                    let damage = repo.damage()?;
                    say(&|paint| damage.painted(paint), &|| damage.json())?;
                    Err(e)
                }
                Err(e) => Err(e),
            }
        }
        Command::UpdateServerInfo => {
            let tags = repo.update_server_info()?;
            say(&|_| String::new(), &|| {
                let mut end = json::end();
                end.text("done", "updated").number("tags", tags);
                format!("{}\n", end.line())
            })
        }
        Command::Recover => {
            let done = repo.recovery();
            say(&|paint| done.painted(paint), &|| done.json())
        }
        Command::CherryPick {
            proceed,
            skip,
            abort,
            commits,
        } => {
            if !repo.indexing()? {
                return Err(follows_git(
                    "git cherry-pick applies the commits of the project, and dvn.lock with them",
                ));
            }
            let done = match (proceed, skip, abort) {
                (true, ..) => repo.sequence_continue(false)?,
                (_, true, _) => repo.sequence_skip(false)?,
                (_, _, true) => repo.sequence_abort(false)?,
                _ => repo.cherry_pick(&commits)?,
            };
            git::upgraded(&repo, json);
            say(&|paint| done.painted(paint), &|| done.json())?;
            // As after a merge: what waits for the person is no success yet.
            Ok(i32::from(done.end == dvn_core::SequenceEnd::Stopped))
        }
        Command::Rebase {
            proceed,
            skip,
            abort,
            interactive,
            onto,
            upstream,
            branch,
        } => {
            if !repo.indexing()? {
                return Err(follows_git(
                    "git rebase moves the commits of the project, and dvn.lock with them",
                ));
            }
            let folder = std::env::temp_dir();
            let done = match (proceed, skip, abort) {
                (true, ..) => repo.sequence_continue(true)?,
                (_, true, _) => repo.sequence_skip(true)?,
                (_, _, true) => repo.sequence_abort(true)?,
                _ => {
                    let mut ask =
                        |commits: &[(String, String)]| todo::edit(folder.as_path(), commits, json);
                    let plan: Option<dvn_core::Plan<'_>> = match interactive {
                        true => Some(&mut ask),
                        false => None,
                    };
                    repo.rebase_with(
                        upstream.as_deref(),
                        onto.as_deref(),
                        branch.as_deref(),
                        plan,
                    )?
                }
            };
            git::upgraded(&repo, json);
            say(&|paint| done.painted(paint), &|| done.json())?;
            Ok(i32::from(done.end == dvn_core::SequenceEnd::Stopped))
        }
        Command::Stash {
            command,
            message,
            include_untracked,
            patch,
        } => {
            if !repo.indexing()? {
                return Err(follows_git(
                    "git stash puts aside the changes of the project. The data stays as it is: commit it, or bring back what dvn.lock names with dvn checkout --lock",
                ));
            }
            let command = match command {
                None => Some(StashCommand::Push {
                    message,
                    include_untracked,
                    patch,
                    paths: Vec::new(),
                }),
                given => given,
            };
            let done = match command {
                None => unreachable!("it is a push then"),
                Some(StashCommand::Push {
                    message,
                    include_untracked,
                    patch,
                    paths,
                }) => {
                    // As git stash -p, by file: a file is the smallest piece there is.
                    let (from, paths) = match patch {
                        false => (cwd.to_path_buf(), paths),
                        true => {
                            let chosen = choose(&repo, include_untracked)?;
                            if chosen.is_empty() {
                                let nothing = dvn_core::Stashed::nothing();
                                return say(&|paint| nothing.painted(paint), &|| nothing.json());
                            }
                            (repo.root().to_path_buf(), chosen)
                        }
                    };
                    git::notes_later(&mut repo);
                    repo.stash_push(message.as_deref(), include_untracked, &from, &paths, |_| {
                        std::ops::ControlFlow::Continue(())
                    })?
                }
                Some(StashCommand::List) => {
                    let all = repo.stash_list()?;
                    return say(&|paint| dvn_core::stash_list(&all, paint), &|| {
                        dvn_core::stash_list_json(&all)
                    });
                }
                Some(StashCommand::Show { .. }) => return Err(Error::invalid("stash show")),
                Some(StashCommand::Pop { index, stash }) => {
                    repo.stash_apply(stashed(stash.as_deref())?, index, true)?
                }
                Some(StashCommand::Apply { index, stash }) => {
                    repo.stash_apply(stashed(stash.as_deref())?, index, false)?
                }
                Some(StashCommand::Drop { stash }) => {
                    repo.stash_drop(Some(stashed(stash.as_deref())?))?
                }
                Some(StashCommand::Clear) => repo.stash_drop(None)?,
                Some(StashCommand::Branch { name, stash }) => {
                    repo.stash_branch(&name, stashed(stash.as_deref())?)?
                }
            };
            git::upgraded(&repo, json);
            say(&|paint| done.painted(paint), &|| done.json())
        }
        Command::Reflog {
            command,
            limit,
            name,
        } => match command {
            Some(ReflogCommand::Expire { expire, .. }) => {
                let which = match expire.as_deref() {
                    None => dvn_core::Expire::Usual,
                    Some("now" | "all") => dvn_core::Expire::Now,
                    Some(time) => {
                        let days = time.strip_suffix(".ago").unwrap_or(time);
                        let days = days.strip_suffix(".days").unwrap_or(days);
                        let days = days.strip_suffix(".day").unwrap_or(days);
                        dvn_core::Expire::Days(days.parse().map_err(|_| {
                            Error::invalid(format!(
                                "{time} is no time. Expected now, or a number of days as 30.days.ago"
                            ))
                        })?)
                    }
                };
                let gone = repo.reflog_expire(which)?;
                say(
                    &|_| match gone {
                        0 => "no entry was old enough to go\n".to_string(),
                        1 => "1 entry of the reflog is gone\n".to_string(),
                        n => format!("{n} entries of the reflog are gone\n"),
                    },
                    &|| {
                        let mut end = json::end();
                        end.number("expired", gone);
                        end.line() + "\n"
                    },
                )
            }
            shown => {
                let name = match shown {
                    Some(ReflogCommand::Show { name: Some(name) }) => name,
                    _ => name.unwrap_or_else(|| "HEAD".to_string()),
                };
                let mut all = repo.reflog_of(&name)?;
                if let Some(limit) = limit {
                    all.truncate(usize::try_from(limit).unwrap_or(usize::MAX))
                }
                say(&|paint| dvn_core::reflog(&all, &name, paint), &|| {
                    dvn_core::reflog_json(&all)
                })
            }
        },
        Command::Gc { dry_run } => {
            let done = repo.gc(dry_run)?;
            say(&|paint| done.painted(paint), &|| done.json())
        }
        Command::Forget { force, paths: raw } => {
            let names = paths(&repo, cwd, &raw)?;
            let tips = git::tips(&repo).unwrap_or_else(|mut e| {
                e.message = format!(
                    "Git was not asked which of these versions its branches and tags name: {}",
                    e.message
                );
                git::warn(&e, json);
                Vec::new()
            });
            let done = repo.forget_beside(&names, force, &tips)?;
            say(&|paint| done.painted(paint), &|| done.json())
        }
        Command::Diff(args) => {
            let mut paths = history_paths(&repo, cwd, &args.paths)?;
            let side = match (args.ours, args.theirs, args.base) {
                (true, ..) => Some(dvn_core::OURS_REV),
                (_, true, _) => Some(dvn_core::THEIRS_REV),
                (.., true) => Some(dvn_core::BASE_REV),
                _ => None,
            };
            if let Some(side) = side {
                paths = repo.unmerged_paths(side, &paths)?;
                if paths.is_empty() {
                    return Err(Error::invalid(
                        "that side has none of the unmerged files, and they are not here either",
                    ));
                }
            }
            let named = |text: &str| match git::split(text) {
                Some((rev, path)) => Ok((rev.to_string(), repo.path(cwd, path)?)),
                None => Err(Error::invalid(format!("expected REV:PATH, not {text}"))),
            };
            // A..B compares the tips. A...B starts at their merge base.
            let range = match &args.revs[..] {
                [one] => dvn_core::RevisionRange::parse(one),
                _ => None,
            };
            let three = range.is_some_and(|range| range.symmetric);
            let mut revs = match range {
                Some(range) => vec![range.from.to_string(), range.to.to_string()],
                None if args.revs.is_empty() && side.is_some() => {
                    vec![side.unwrap_or_default().to_string()]
                }
                None => args.revs.clone(),
            };
            if args.staged {
                if !repo.indexing()? {
                    return Err(follows_git(
                        "Git has the index of the project: git diff --cached",
                    ));
                }
                if revs.len() > 1 {
                    return Err(Error::invalid(
                        "--staged compares the index with one commit: dvn diff --staged [REV]",
                    ));
                }
            }
            let pair = match &revs[..] {
                [old, new] if !three && git::split(old).or(git::split(new)).is_some() => {
                    if !paths.is_empty() {
                        return Err(Error::invalid("REV:PATH already names the file"));
                    }
                    Some((named(old)?, named(new)?))
                }
                _ => None,
            };
            match &pair {
                Some((old, new)) => git::name(&mut repo, [&old.0[..], &new.0])?,
                None if three => git::name_commits(&mut repo, revs.iter().map(String::as_str))?,
                None => git::name(&mut repo, revs.iter().map(String::as_str))?,
            }
            if three {
                let (a, b) = (&revs[0], &revs[1]);
                let (base, several) = repo.merge_base(a, b)?;
                if several {
                    let e = Error::invalid(format!(
                        "{a} and {b} have several merge bases. Comparing from {base}"
                    ))
                    .named("multiple-merge-bases");
                    git::warn(&e, json);
                }
                revs[0] = base;
            }
            if args.staged {
                revs = vec![
                    revs.pop().unwrap_or_else(|| dvn_core::HEAD_REV.into()),
                    dvn_core::INDEX_REV.into(),
                ];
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
            branch,
            output,
            into,
            lock,
            rev,
            paths: raw,
        } => {
            // Every file is no list of files, for the lock and for an export.
            let named = specs(&repo, cwd, &raw)?;
            let selected = match named.iter().any(|name| name.is_empty()) {
                true => Vec::new(),
                false => named.clone(),
            };
            if output.is_some() && selected.is_empty() {
                return Err(Error::invalid("--output takes one file after --"));
            }
            if let Some(name) = &branch {
                let done = repo.switch_to(Start::New(name, rev.as_deref()), force)?;
                git::upgraded(&repo, json);
                return say(&|paint| done.painted(paint), &|| done.json());
            }
            // As in Git: without a path this goes to a branch or a commit. With dvn.lock
            // the branches of Git lead, and it puts the files of the revision in place.
            let moves = !lock && output.is_none() && into.is_none() && raw.is_empty();
            if moves && repo.lock().is_none() {
                let Some(rev) = &rev else {
                    return Err(Error::invalid(
                        "name the branch or the commit to go to: dvn checkout NAME",
                    )
                    .next("list the branches", "dvn branch"));
                };
                let previous;
                let rev = if rev == "-" {
                    previous = repo.previous()?.ok_or_else(|| {
                        Error::invalid("HEAD was nowhere else before").named("unknown-revision")
                    })?;
                    &previous
                } else {
                    rev
                };
                let start = match repo.switchable(rev) {
                    true => Start::Branch(rev),
                    false => Start::Detached(rev),
                };
                let done = repo.switch_to(start, force)?;
                git::upgraded(&repo, json);
                return say(&|paint| done.painted(paint), &|| done.json());
            }
            if lock {
                // Also if it is refused: the files may be here all the same.
                git::keep_out(&repo).unwrap_or_else(|e| git::warn(&e, json));
                let done = repo.checkout_lock(&selected, force)?;
                return say(&|paint| done.painted(paint), &|| done.json());
            }
            // Without a tree, path checkout writes the index to the worktree.
            // Even -f leaves staged changes alone.
            if rev.is_none()
                && output.is_none()
                && into.is_none()
                && !raw.is_empty()
                && repo.indexing()?
            {
                let done = repo.restore_worktree(None, &named)?;
                return say(&|paint| done.painted(paint), &|| done.json());
            }
            let rev = match rev {
                Some(rev) => rev,
                None if !raw.is_empty() => "HEAD".into(),
                None => return Err(Error::invalid("name the commit to take the files from")),
            };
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
                let done = match named.is_empty() {
                    true => repo.checkout(&rev, &[], force)?,
                    false => repo.restore_from(&rev, &named, force)?,
                };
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
/// The commit that a revision names, and what it changed against the commit before it.
/// None if there is no repository here or no such revision: then the word is a file.
fn show_commit(args: &ShowArgs, json: bool, limits: Limits, cwd: &Path) -> Result<Option<i32>> {
    let Ok(mut repo) = open(cwd, false, limits, json) else {
        return Ok(None);
    };
    git::history(&mut repo, false)?;
    git::name_commits(&mut repo, [&args.file[..]])?;
    let tips = match repo.lock() {
        Some(_) => git::tips(&repo).unwrap_or_default(),
        None => Vec::new(),
    };
    let log = match repo.log_one(&args.file, &tips) {
        Ok(log) => log,
        Err(e) if e.name == "unknown-revision" && !args.file.starts_with("git:") => {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    if args.rows.is_some() || args.sheet.is_some() || args.table_id {
        return Err(Error::invalid(format!(
            "{} is a commit. --rows, --sheet and --table-id are for a file: dvn show {}:PATH",
            args.file, args.file
        )));
    }
    let Some(shown) = log.commits.first() else {
        return Ok(None);
    };
    let before = shown.parent.clone();
    let revs = [
        before.unwrap_or_else(|| dvn_core::EMPTY_REV.to_string()),
        shown.id.clone(),
    ];
    let mut opts = DiffOptions::default();
    opts.json = json;
    opts.limit = args.limit;
    opts.columns = flat(args.columns.clone());
    opts.full = args.full;
    opts.width = args.width.map_or_else(terminal, usize::from);
    answer(anstream::ColorChoice::Auto, !json, |color, out| {
        opts.color = color;
        let head = match json {
            // The one last line of the answer is that of the comparison.
            true => {
                let lines = log.json();
                let lines: Vec<&str> = lines.lines().collect();
                let commits = &lines[..lines.len().saturating_sub(1)];
                commits.iter().map(|line| format!("{line}\n")).collect()
            }
            false => log.painted(Paint(color)),
        };
        out.write_all(head.as_bytes())?;
        repo.diff(&revs, &[], &opts, out)
    })?;
    Ok(Some(0))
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
            git::history(&mut repo, false)?;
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
            let old = arg.get_all_aliases().unwrap_or_default();
            let old = old.iter().any(|old| name.strip_prefix("--") == Some(old));
            short.as_deref() == Some(name) || long.as_deref() == Some(name) || old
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
    // The same room for the work on every system: the first thread of a program has
    // 1 MiB on Windows and 8 MiB elsewhere.
    let work = std::thread::Builder::new().stack_size(16 << 20).spawn(work);
    match work.map(|work| work.join()) {
        Ok(Ok(())) => {}
        // A panic has said what it is.
        Ok(Err(_)) => std::process::exit(101),
        Err(e) => {
            eprintln!("error: no thread could be started: {e}");
            std::process::exit(5)
        }
    }
}
fn work() {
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
