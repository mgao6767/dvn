//! Inspecting working files, committed inputs and individual values.
use super::{Context, Names, flat, follows_git, history_paths, paths};
use crate::{answer, git, terminal};
use clap::{Args, ValueEnum};
use dvn_core::{
    Change, DiffOptions, Error, Lock, Outcome, Paint, Result, ShowOptions, check_lock, diff_files,
    show_file,
};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Args)]
pub(crate) struct Status {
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
}

pub(super) fn status(cx: Context<'_>, args: Status) -> Result<i32> {
    let Status {
        short,
        branch,
        exact,
        limit,
        lock,
        exit_code,
        rev,
    } = args;
    let report = |status: answer::LockStatus, lock: &Lock| {
        cx.say(
            |paint| status.text(lock, limit, paint),
            || status.json(lock),
        )?;
        Ok(i32::from(exit_code && status.different() != 0))
    };
    let lock = lock || exit_code;
    if let Some((folder, lock)) = check_against(cx.cwd, lock, rev.as_deref())? {
        let status = answer::LockStatus {
            files: check_lock(folder, &lock, cx.limits)?,
            tracked: None,
            remote: false,
        };
        return report(status, &lock);
    }
    let repo = cx.read()?;
    if lock {
        // A lock is used to verify a citation. Give the same answer as a
        // reader with just the files and the lock, even with cached hints.
        let status = answer::LockStatus {
            files: repo.lock_status(true)?,
            tracked: Some(repo.tracked()),
            remote: !repo.remotes().is_empty(),
        };
        let lock = repo.lock().cloned().unwrap_or_default();
        report(status, &lock)
    } else {
        let status = repo.status(exact)?;
        cx.say(
            |paint| match short {
                true if branch => answer::status_branch(&status) + &status.short(),
                true => status.short(),
                false => status.painted(limit, paint),
            },
            || status.json(),
        )
    }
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

pub(super) const SHOW: &str = "\
Shows rows from a file on disk or in history. Reads CSV and other text, SAS, Stata,
SPSS, R, Parquet, Feather and Excel files, NumPy arrays and archives, FITS images
and tables, NIfTI volumes, MRC maps, HDF5 datasets, NetCDF and MATLAB variables.

  dvn show loans.dta
  dvn show HEAD~3:loans.sas7bdat --rows 501:520 --columns loan,rate
  dvn show book.xlsx --sheet Notes
  dvn show volume.nii.gz --rows 257:260 --columns 1,2,3
  dvn show run.h5 --limit 10

In files of text, rows are lines, and line 1 often holds the names of the columns.";

#[derive(Args)]
pub(crate) struct ShowArgs {
    /// A file on the disk, or REV:PATH for one in a commit
    #[arg(value_name = "FILE")]
    pub(super) file: String,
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

pub(super) fn show(cx: Context<'_>, args: ShowArgs) -> Result<i32> {
    // As in Git, a revision alone is its commit and what it changed. A file of
    // that name on the disk comes first, as it did before.
    let commit = !cx.cwd.join(&args.file).exists() && git::split(&args.file).is_none();
    if commit && let Some(done) = show_commit(cx, &args)? {
        return Ok(done);
    }
    show_file_or_revision(cx, args)
}

pub(super) fn show_stash(cx: Context<'_>, n: u64) -> Result<i32> {
    // What an entry changed is what its commit changed.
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
    match show_commit(cx, &args)? {
        Some(done) => Ok(done),
        None => {
            cx.read()?.stash_revs(n)?;
            Err(Error::invalid(format!("stash@{{{n}}} cannot be shown")))
        }
    }
}

/// The commit that a revision names, and what it changed against the commit before it.
/// None if there is no repository here or no such revision: then the word is a file.
fn show_commit(cx: Context<'_>, args: &ShowArgs) -> Result<Option<i32>> {
    let Ok(mut repo) = cx.read() else {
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
    opts.json = cx.json;
    opts.limit = args.limit;
    opts.columns = flat(args.columns.clone());
    opts.full = args.full;
    opts.width = args.width.map_or_else(terminal, usize::from);
    answer(anstream::ColorChoice::Auto, !cx.json, |color, out| {
        opts.color = color;
        let head = match cx.json {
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

fn show_file_or_revision(cx: Context<'_>, args: ShowArgs) -> Result<i32> {
    let mut opts = ShowOptions::default();
    opts.rows = args.rows;
    opts.limit = args.limit;
    opts.columns = flat(args.columns);
    opts.sheet = args.sheet;
    opts.full = args.full;
    opts.table_id = args.table_id;
    opts.json = cx.json;
    opts.width = args.width.map_or_else(terminal, usize::from);
    let file = Path::new(&args.file);
    // A drive such as C: is no revision.
    let stored = match git::split(&args.file) {
        None if args.file.starts_with("git:") && !cx.cwd.join(file).exists() => {
            let why = format!("{} names no file. Expected git:REV:PATH", args.file);
            return Err(Error::invalid(why));
        }
        Some((rev, path)) if rev.len() > 1 && !cx.cwd.join(file).exists() => Some((rev, path)),
        _ => None,
    };
    let repo = match stored {
        Some((rev, path)) => {
            let mut repo = cx.read()?;
            git::history(&mut repo, false)?;
            let path = repo.path(cx.cwd, path)?;
            git::name(&mut repo, [rev])?;
            Some((repo, path))
        }
        None => None,
    };
    answer(anstream::ColorChoice::Auto, !cx.json, |color, out| {
        opts.color = color;
        match (&repo, stored) {
            (Some((repo, path)), Some((rev, _))) => repo.show(rev, path, &opts, out),
            _ => show_file(file, cx.limits, &opts, out),
        }
    })?;
    Ok(0)
}

pub(super) const DIFF: &str = "\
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

#[derive(Clone, Copy, ValueEnum)]
enum Only {
    Added,
    Removed,
    Changed,
}

#[derive(Args)]
pub(crate) struct DiffArgs {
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
    pub(super) files: Option<Vec<PathBuf>>,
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

pub(super) fn diff(cx: Context<'_>, mut args: DiffArgs) -> Result<i32> {
    if let Some(files) = args.files.take() {
        return args.show(cx.json, |opts, out| {
            diff_files(&files[0], &files[1], cx.limits, opts, out)
        });
    }
    if let Some(files) = args.lock.take() {
        let raw = std::mem::take(&mut args.paths);
        return args.show(cx.json, |opts, out| {
            let open = || cx.read();
            git::compare(
                &files,
                &raw,
                opts,
                open,
                |repo, raw| paths(repo, cx.cwd, raw),
                out,
            )
        });
    }
    diff_history(cx, args)
}

fn diff_history(cx: Context<'_>, mut args: DiffArgs) -> Result<i32> {
    // Two names of files without --files are a likely slip.
    let slip = match &args.revs[..] {
        [a, b] if cx.cwd.join(a).is_file() && cx.cwd.join(b).is_file() => {
            let (a, b) = (dvn_core::word(a), dvn_core::word(b));
            Some(format!("dvn diff --no-index {a} {b}"))
        }
        [a] if cx.cwd.join(a).is_file() => Some(format!("dvn diff -- {}", dvn_core::word(a))),
        _ => None,
    };
    let hint = |e: Error| match &slip {
        Some(command) if e.code == 2 => e.next("compare these files", command.clone()),
        _ => e,
    };
    let mut repo = cx.read().map_err(hint)?;
    git::history(&mut repo, false)?;
    let mut paths = history_paths(&repo, cx.cwd, &args.paths)?;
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
        None => std::mem::take(&mut args.revs),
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
    if let [old, new] = &revs[..]
        && !three
        && (git::split(old).is_some() || git::split(new).is_some())
    {
        if !paths.is_empty() {
            return Err(Error::invalid("REV:PATH already names the file"));
        }
        let named = |text: &str| match git::split(text) {
            Some((rev, path)) => Ok((rev.to_string(), repo.path(cx.cwd, path)?)),
            None => Err(Error::invalid(format!("expected REV:PATH, not {text}"))),
        };
        let (old, new) = (named(old)?, named(new)?);
        git::name(&mut repo, [&old.0[..], &new.0])?;
        return args.show(cx.json, |opts, out| {
            repo.diff_between((&old.0, &old.1), (&new.0, &new.1), opts, out)
        });
    }
    if three {
        git::name_commits(&mut repo, revs.iter().map(String::as_str))?;
        let (a, b) = (&revs[0], &revs[1]);
        let (base, several) = repo.merge_base(a, b)?;
        if several {
            let e = Error::invalid(format!(
                "{a} and {b} have several merge bases. Comparing from {base}"
            ))
            .named("multiple-merge-bases");
            git::warn(&e, cx.json);
        }
        revs[0] = base;
    } else {
        git::name(&mut repo, revs.iter().map(String::as_str))?;
    }
    if args.staged {
        revs = vec![
            revs.pop().unwrap_or_else(|| dvn_core::HEAD_REV.into()),
            dvn_core::INDEX_REV.into(),
        ];
    }
    args.show(cx.json, |opts, out| {
        repo.diff(&revs, &paths, opts, out).map_err(hint)
    })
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
