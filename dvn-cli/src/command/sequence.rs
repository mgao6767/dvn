//! Merging, replaying commits and putting changes aside.
use super::{Context, follows_git, inspect};
use crate::{answer, git, todo};
use clap::{Args, Subcommand};
use dvn_core::{Error, Repo, Result, Stashed};
use std::io::{self, Write};

#[derive(Args)]
pub(crate) struct Merge {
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
}

pub(super) fn merge(cx: Context<'_>, args: Merge) -> Result<i32> {
    let Merge {
        ff_only,
        no_ff,
        proceed,
        abort,
        message,
        name,
    } = args;
    let mut repo = cx.write()?;
    if !repo.indexing()? {
        return Err(follows_git(
            "git merge merges the branches of the project, and dvn.lock with them",
        ));
    }
    if proceed {
        git::notes_later(&mut repo);
        let done = repo.merge_continue()?;
        git::upgraded(&repo, cx.json);
        return cx.say(|paint| done.painted(paint), || done.json());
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
    git::upgraded(&repo, cx.json);
    cx.say(|paint| done.painted(paint), || done.json())?;
    // As in Git: a merge that waits for the person is no success yet.
    Ok(match done.end {
        dvn_core::MergeEnd::Conflicts => 1,
        _ => 0,
    })
}

#[derive(Args)]
pub(crate) struct Revert {
    /// The commit to undo
    #[arg(value_name = "COMMIT")]
    rev: String,
}

pub(super) fn revert(cx: Context<'_>, args: Revert) -> Result<i32> {
    let Revert { rev } = args;
    let mut repo = cx.write()?;
    git::history(&mut repo, true)?;
    git::notes_later(&mut repo);
    let done = repo.revert(&rev)?;
    git::upgraded(&repo, cx.json);
    let staged = git::stage(&repo, cx.json);
    cx.say(
        |paint| done.painted(paint) + &answer::staged(&staged, paint),
        || answer::staged_json(&staged, done.json()),
    )
}

#[derive(Args)]
pub(crate) struct CherryPick {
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
}

pub(super) fn cherry_pick(cx: Context<'_>, args: CherryPick) -> Result<i32> {
    let CherryPick {
        proceed,
        skip,
        abort,
        commits,
    } = args;
    let mut repo = cx.write()?;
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
    git::upgraded(&repo, cx.json);
    cx.say(|paint| done.painted(paint), || done.json())?;
    // As after a merge: what waits for the person is no success yet.
    Ok(i32::from(done.end == dvn_core::SequenceEnd::Stopped))
}

#[derive(Args)]
pub(crate) struct Rebase {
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
}

pub(super) fn rebase(cx: Context<'_>, args: Rebase) -> Result<i32> {
    let Rebase {
        proceed,
        skip,
        abort,
        interactive,
        onto,
        upstream,
        branch,
    } = args;
    let mut repo = cx.write()?;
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
                |commits: &[(String, String)]| todo::edit(folder.as_path(), commits, cx.json);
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
    git::upgraded(&repo, cx.json);
    cx.say(|paint| done.painted(paint), || done.json())?;
    Ok(i32::from(done.end == dvn_core::SequenceEnd::Stopped))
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

#[derive(Args)]
pub(crate) struct Stash {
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
}

pub(super) fn stash(cx: Context<'_>, args: Stash) -> Result<i32> {
    let Stash {
        command,
        message,
        include_untracked,
        patch,
    } = args;
    let command = command.unwrap_or(StashCommand::Push {
        message,
        include_untracked,
        patch,
        paths: Vec::new(),
    });
    match command {
        StashCommand::Show { stash } => inspect::show_stash(cx, stashed(stash.as_deref())?),
        StashCommand::List => {
            let repo = stash_repo(cx, false)?;
            let all = repo.stash_list()?;
            cx.say(
                |paint| dvn_core::stash_list(&all, paint),
                || dvn_core::stash_list_json(&all),
            )
        }
        StashCommand::Push {
            message,
            include_untracked,
            patch,
            paths,
        } => change_stash(cx, |repo| {
            // As git stash -p, by file: a file is the smallest piece there is.
            let (from, paths) = match patch {
                false => (cx.cwd.to_path_buf(), paths),
                true => {
                    let chosen = choose(repo, include_untracked)?;
                    if chosen.is_empty() {
                        return Ok(Stashed::nothing());
                    }
                    (repo.root().to_path_buf(), chosen)
                }
            };
            git::notes_later(repo);
            repo.stash_push(message.as_deref(), include_untracked, &from, &paths, |_| {
                std::ops::ControlFlow::Continue(())
            })
        }),
        StashCommand::Pop { index, stash } => change_stash(cx, |repo| {
            repo.stash_apply(stashed(stash.as_deref())?, index, true)
        }),
        StashCommand::Apply { index, stash } => change_stash(cx, |repo| {
            repo.stash_apply(stashed(stash.as_deref())?, index, false)
        }),
        StashCommand::Drop { stash } => {
            change_stash(cx, |repo| repo.stash_drop(Some(stashed(stash.as_deref())?)))
        }
        StashCommand::Clear => change_stash(cx, |repo| repo.stash_drop(None)),
        StashCommand::Branch { name, stash } => change_stash(cx, |repo| {
            repo.stash_branch(&name, stashed(stash.as_deref())?)
        }),
    }
}

fn stash_repo(cx: Context<'_>, writer: bool) -> Result<Repo> {
    let repo = cx.open(writer)?;
    if !repo.indexing()? {
        return Err(follows_git(
            "git stash puts aside the changes of the project. The data stays as it is: commit it, or bring back what dvn.lock names with dvn checkout --lock",
        ));
    }
    Ok(repo)
}

fn change_stash(cx: Context<'_>, edit: impl FnOnce(&mut Repo) -> Result<Stashed>) -> Result<i32> {
    let mut repo = stash_repo(cx, true)?;
    let done = edit(&mut repo)?;
    git::upgraded(&repo, cx.json);
    cx.say(|paint| done.painted(paint), || done.json())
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
