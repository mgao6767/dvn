//! Creating, connecting and maintaining a repository.
use super::{Context, paths};
use crate::{git, synced, terminal};
use clap::{Args, Subcommand, ValueEnum};
use dvn_core::{Error, Profile, Repo, Result, Tone, json};
use std::path::{Path, PathBuf};

pub(super) const GIT: &str = "\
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

// A folder that a service copies to other computers is no place for a history.
fn warn_synced(place: &Path, json: bool) {
    let place = place.canonicalize().unwrap_or_else(|_| place.to_path_buf());
    if let Some(service) = synced::service(&place, &|path| path.exists()) {
        let e = Error::invalid(format!("this folder is in {service}, and dvn is not tested in folders that a service copies to other computers. Such a service copies the history file by file, so another computer can hold it half written, and two computers that commit give it conflicting copies. Use the project from one computer at a time, let the copying finish in between, and keep a backup"))
        .named("synced-folder")
        .next("check the history after it was copied", "dvn fsck");
        git::warn(&e, json)
    }
}

#[derive(Args)]
pub(crate) struct Init {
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
}

pub(super) fn init(cx: Context<'_>, args: Init) -> Result<i32> {
    let Init {
        bare,
        profile,
        storage,
        dir,
    } = args;
    let profile = match profile {
        Chunks::Fixed => Profile::Fixed,
        Chunks::Cdc => Profile::Gear,
    };
    let compact = matches!(storage, Storage::Compact);
    let place = match &dir {
        Some(dir) => cx.cwd.join(dir),
        None => cx.cwd.to_path_buf(),
    };
    let place = place.as_path();
    if bare {
        Repo::init_bare(place, profile, compact)?
    } else {
        if dir.is_some() {
            std::fs::create_dir_all(place)?
        }
        Repo::init_with_storage(place, profile, compact)?;
        git::shelter_or_warn(place, cx.json);
        if git::linked(place) {
            let e = Error::invalid("this is a linked working tree of Git, and git worktree remove deletes it without asking, with the data and the history that dvn keeps here")
            .named("history-at-risk")
            .next("let Git refuse that", "git worktree lock .");
            git::warn(&e, cx.json)
        }
    }
    warn_synced(place, cx.json);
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
    cx.say(
        |paint| {
            let head = paint.head(Tone::Good, "initialised");
            format!("{head} {path}\n{}", paint.soft(next))
        },
        || {
            let mut end = json::end();
            end.text("path", &path);
            if bare {
                end.flag("bare", true);
            }
            format!("{}\n", end.line())
        },
    )
}

#[derive(Args)]
pub(crate) struct Clone {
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
}

pub(super) fn clone(cx: Context<'_>, args: Clone) -> Result<i32> {
    let Clone {
        bare,
        branch,
        source,
        dir,
    } = args;
    let (repo, done) = Repo::clone_from(
        &source,
        cx.cwd,
        dir.as_deref(),
        bare,
        branch.as_deref(),
        cx.limits,
    )?;
    let place = Path::new(&done.path);
    if !bare {
        git::shelter_or_warn(place, cx.json)
    }
    warn_synced(place, cx.json);
    drop(repo);
    cx.say(|paint| done.painted(paint), || done.json())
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
pub(crate) struct Git {
    #[command(subcommand)]
    command: GitCommand,
}

pub(super) fn git(cx: Context<'_>, args: Git) -> Result<i32> {
    let Git { command } = args;
    match command {
        GitCommand::Hook { args } => {
            git::hooked(&args, cx.limits);
            Ok(0)
        }
        GitCommand::DiffDriver { args } => git::driver(&args, cx.limits, terminal()).map(|()| 0),
        GitCommand::MergeDriver { files } => git::merge(&files).map(i32::from),
        GitCommand::Off => {
            let done = git::off(cx.cwd)?;
            cx.say(|paint| done.text(paint), || done.json())
        }
        GitCommand::On {
            table_ids,
            no_table_ids,
        } => {
            // For somebody who has Git already, this one command sets up all of it.
            let started = git::start(cx.cwd, cx.json)?;
            let mut repo = cx.write()?;
            let tables = if table_ids {
                Some(true)
            } else if no_table_ids {
                Some(false)
            } else {
                None
            };
            repo.nothing_staged()?;
            let mut done = git::on(&mut repo, cx.cwd, tables, cx.json)?;
            done.started = started.map(|path| path.display().to_string());
            cx.say(|paint| done.text(paint), || done.json())
        }
    }
}

#[derive(Args)]
pub(crate) struct Config {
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
}

pub(super) fn config(cx: Context<'_>, args: Config) -> Result<i32> {
    let Config {
        unset,
        list,
        key,
        value,
    } = args;
    let mut repo = cx.open(value.is_some() || unset)?;
    if list {
        let all = repo.config_list();
        return cx.say(
            |_| {
                all.iter()
                    .map(|(key, value)| format!("{key}={value}\n"))
                    .collect()
            },
            || {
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
        git::upgraded(&repo, cx.json);
        let now = repo.config_get(&key);
        return cx.say(
            |paint| match &now {
                Some(value) => {
                    format!("{} {key}: {value}\n", paint.head(Tone::Good, "set"))
                }
                None => format!("{} {key}\n", paint.head(Tone::Good, "unset")),
            },
            || end(now.as_deref()),
        );
    }
    // As in Git: a setting that is not set shows as nothing, and the exit code says so.
    let now = repo.config_get(&key);
    cx.say(
        |_| now.iter().map(|value| format!("{value}\n")).collect(),
        || end(now.as_deref()),
    )?;
    Ok(i32::from(now.is_none()))
}

#[derive(Args)]
pub(crate) struct Verify {
    /// Restore damaged records from matching bytes in working files
    #[arg(long)]
    repair: bool,
    /// Ask this remote for chunks that working files cannot supply
    #[arg(long, requires = "repair", value_name = "REMOTE")]
    from: Option<String>,
}

pub(super) fn verify(cx: Context<'_>, args: Verify) -> Result<i32> {
    let Verify { repair, from } = args;
    let mut repo = cx.open(repair)?;
    let checked = match from {
        Some(name) => repo.repair_from(&name),
        None if repair => repo.repair(),
        None => repo.verify(),
    };
    match checked {
        Ok(done) => cx.say(|paint| done.painted(paint), || done.json()),
        Err(e) if e.code == 4 => {
            // The answer is what is lost, and the error says why.
            let damage = repo.damage()?;
            cx.say(|paint| damage.painted(paint), || damage.json())?;
            Err(e)
        }
        Err(e) => Err(e),
    }
}

pub(super) fn recover(cx: Context<'_>) -> Result<i32> {
    let repo = cx.write()?;
    let done = repo.recovery();
    cx.say(|paint| done.painted(paint), || done.json())
}

#[derive(Args)]
pub(crate) struct Gc {
    /// Only say what would be removed
    #[arg(long)]
    dry_run: bool,
}

pub(super) fn gc(cx: Context<'_>, args: Gc) -> Result<i32> {
    let Gc { dry_run } = args;
    let mut repo = cx.open(!dry_run)?;
    let done = repo.gc(dry_run)?;
    cx.say(|paint| done.painted(paint), || done.json())
}

#[derive(Args)]
pub(crate) struct Forget {
    /// Do it. Without this, only say what would be forgotten
    #[arg(long)]
    force: bool,
    /// Files and folders whose old versions go
    #[arg(required = true, value_name = "PATH")]
    paths: Vec<String>,
}

pub(super) fn forget(cx: Context<'_>, args: Forget) -> Result<i32> {
    let Forget { force, paths: raw } = args;
    let mut repo = cx.open(force)?;
    let names = paths(&repo, cx.cwd, &raw)?;
    let tips = git::tips(&repo).unwrap_or_else(|mut e| {
        e.message = format!(
            "Git was not asked which of these versions its branches and tags name: {}",
            e.message
        );
        git::warn(&e, cx.json);
        Vec::new()
    });
    let done = repo.forget_beside(&names, force, &tips)?;
    cx.say(|paint| done.painted(paint), || done.json())
}

pub(super) fn update_server_info(cx: Context<'_>) -> Result<i32> {
    let mut repo = cx.write()?;
    let tags = repo.update_server_info()?;
    cx.say(
        |_| String::new(),
        || {
            let mut end = json::end();
            end.text("done", "updated").number("tags", tags);
            format!("{}\n", end.line())
        },
    )
}
