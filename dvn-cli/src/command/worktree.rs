//! Changes to working files and the index, and recording them in history.
use super::{Context, check_paths, follows_git, paths, specs};
use crate::{answer, git, tell};
use clap::{Args, ValueEnum};
use dvn_core::{AddOptions, Device, Error, Repo, Reset as ResetMode, Result, Start, Tone, json};
use std::{
    io::{self, IsTerminal},
    path::{Path, PathBuf},
    time::Instant,
};

pub(super) const CHECKOUT: &str = "\
As in Git, `dvn checkout NAME` goes to a branch and `dvn checkout REV` to a commit on no
branch: HEAD moves, and the files that differ between the two commits are put in place.

With paths after --, HEAD stays where it is. In a standalone repository, `dvn checkout -- PATH`
restores the working file from the index and leaves staged changes intact. With a revision,
`dvn checkout REV -- PATH` restores and stages that version. Use . for the current folder.

With dvn.lock the branches of Git lead, and `dvn checkout REV` restores every file.

With --lock, the files are those that dvn.lock names, which Git keeps beside the code. A file
is replaced without --force if a commit has what it holds now.";

#[derive(Args)]
pub(crate) struct Add {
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
}

pub(super) fn add(cx: Context<'_>, args: Add) -> Result<i32> {
    let Add {
        all,
        update,
        force,
        paths,
    } = args;
    let mut repo = cx.write()?;
    if repo.indexing()? {
        let options = AddOptions::new(all, update, force);
        let done = repo.add(cx.cwd, &paths, options, |_| {
            std::ops::ControlFlow::Continue(())
        })?;
        git::upgraded(&repo, cx.json);
        return cx.say(|paint| done.painted(paint), || done.json());
    }
    if all || update || force {
        return Err(follows_git(
            "dvn add takes the names of files and tracks them",
        ));
    }
    let (files, skipped) = repo.find(cx.cwd, &paths)?;
    let (files, shared) = git::choose(&repo, cx.cwd, &paths, files)?;
    let mut done = repo.track(&files, true)?;
    done.skipped = skipped;
    let new = git::keep_ignored(&repo, cx.json);
    cx.say(
        |paint| done.painted(true, paint) + &shared.text(paint) + &answer::ignored(&new, paint),
        || {
            let mut all = done.clone();
            all.skipped += shared.skipped.len() as u64;
            shared.json() + &answer::ignored_json(&new) + &all.json(true)
        },
    )
}

#[derive(Args)]
pub(crate) struct Rm {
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
}

pub(super) fn rm(cx: Context<'_>, args: Rm) -> Result<i32> {
    let Rm {
        cached,
        force,
        recursive,
        paths: raw,
    } = args;
    let mut repo = cx.write()?;
    if repo.indexing()? {
        let done = repo.remove(&specs(&repo, cx.cwd, &raw)?, cached, force, recursive)?;
        git::upgraded(&repo, cx.json);
        return cx.say(
            |paint| answer::removed(&done, cached, paint),
            || done.json(false),
        );
    }
    if !cached || force || recursive {
        return Err(follows_git(
            "dvn deletes no files and takes each by its name: dvn rm --cached -- PATH",
        ));
    }
    let files = paths(&repo, cx.cwd, &raw)?;
    let done = repo.track(&files, false)?;
    git::include(&repo, &files).unwrap_or_else(|e| git::warn(&e, cx.json));
    cx.say(|paint| done.painted(false, paint), || done.json(false))
}

#[derive(Clone, Copy, ValueEnum)]
enum Hasher {
    /// The same as cpu: measured CUDA hashing did not speed commits up
    Auto,
    Cpu,
    Cuda,
}

#[derive(Args)]
pub(crate) struct Commit {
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
}

pub(super) fn commit(cx: Context<'_>, args: Commit) -> Result<i32> {
    let Commit {
        all,
        message,
        amend,
        device,
        paths: raw,
        ..
    } = args;
    check_paths(&raw)?;
    let mut repo = cx.write()?;
    git::history(&mut repo, true)?;
    let files = paths(&repo, cx.cwd, &raw)?;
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
        git::upgraded(&repo, cx.json);
        commit_advice(&repo, &done, false, cx.json);
        return cx.say(|paint| done.painted(paint), || done.json());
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
    let interactive = io::stderr().is_terminal() && !cx.json;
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
    git::upgraded(&repo, cx.json);
    commit_advice(&repo, &done, all, cx.json);
    let new = git::keep_ignored(&repo, cx.json);
    let staged = git::stage(&repo, cx.json);
    cx.say(
        |paint| {
            done.painted(paint) + &answer::ignored(&new, paint) + &answer::staged(&staged, paint)
        },
        || answer::ignored_json(&new) + &answer::staged_json(&staged, done.json()),
    )?;
    if interactive {
        let time = format!("{:.3} s", start.elapsed().as_secs_f64());
        tell(|paint| paint.soft(&time) + "\n")
    }
    Ok(0)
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

#[derive(Args)]
pub(crate) struct Switch {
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
}

pub(super) fn switch(cx: Context<'_>, args: Switch) -> Result<i32> {
    let Switch {
        create,
        detach,
        discard_changes,
        target,
    } = args;
    let mut repo = cx.write()?;
    // As in Git, - is where HEAD was before.
    let (detach, target) = match target.as_deref() {
        Some("-") => {
            let before = repo.previous()?.ok_or_else(|| {
                Error::invalid("HEAD was nowhere else before, so - names nothing")
                    .named("unknown-revision")
                    .next("list the branches", "dvn branch")
            })?;
            let commit = before.len() == 64 && before.bytes().all(|b| b.is_ascii_hexdigit());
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
    switch_to(cx, &mut repo, start, discard_changes)
}

fn switch_to(cx: Context<'_>, repo: &mut Repo, start: Start<'_>, force: bool) -> Result<i32> {
    let done = repo.switch_to(start, force)?;
    git::upgraded(repo, cx.json);
    cx.say(|paint| done.painted(paint), || done.json())
}

#[derive(Args)]
pub(crate) struct Restore {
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
}

pub(super) fn restore(cx: Context<'_>, args: Restore) -> Result<i32> {
    let Restore {
        source,
        staged,
        worktree,
        ours,
        theirs,
        paths: raw,
    } = args;
    let mut repo = cx.write()?;
    let names = specs(&repo, cx.cwd, &raw)?;
    if ours || theirs {
        let side = match ours {
            true => dvn_core::OURS_REV,
            false => dvn_core::THEIRS_REV,
        };
        let done = repo.restore_side(side, &names)?;
        return cx.say(|paint| done.painted(paint), || done.json());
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
        return cx.say(|paint| done.painted(paint), || done.json());
    }
    if staged && !worktree {
        let done = repo.unstage(source.as_deref(), &names)?;
        git::upgraded(&repo, cx.json);
        return cx.say(
            |paint| dvn_core::unstaged(&done, paint),
            || dvn_core::unstaged_json(&done),
        );
    }
    let done = match staged {
        true => repo.restore_from(source.as_deref().unwrap_or("HEAD"), &names, true)?,
        false => repo.restore_worktree(source.as_deref(), &names)?,
    };
    git::upgraded(&repo, cx.json);
    cx.say(|paint| done.painted(paint), || done.json())
}

#[derive(Args)]
pub(crate) struct Reset {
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
}

pub(super) fn reset(cx: Context<'_>, args: Reset) -> Result<i32> {
    let Reset {
        soft,
        hard,
        rev,
        paths: raw,
        ..
    } = args;
    let mut repo = cx.write()?;
    if !raw.is_empty() {
        if soft || hard {
            return Err(Error::invalid(
                "with names of files, reset changes only the index: leave out --soft and --hard",
            ));
        }
        if !repo.indexing()? {
            return Err(follows_git("to do this in Git: git reset -- PATH"));
        }
        let done = repo.unstage(rev.as_deref(), &specs(&repo, cx.cwd, &raw)?)?;
        git::upgraded(&repo, cx.json);
        return cx.say(
            |paint| dvn_core::unstaged(&done, paint),
            || dvn_core::unstaged_json(&done),
        );
    }
    let mode = match (soft, hard) {
        (true, _) => ResetMode::Soft,
        (_, true) => ResetMode::Hard,
        _ => ResetMode::Mixed,
    };
    let done = repo.reset(mode, rev.as_deref())?;
    git::upgraded(&repo, cx.json);
    cx.say(|paint| done.painted(paint), || done.json())
}

#[derive(Args)]
pub(crate) struct Checkout {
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
}

pub(super) fn checkout(cx: Context<'_>, args: Checkout) -> Result<i32> {
    let Checkout {
        force,
        branch,
        output,
        into,
        lock,
        rev,
        paths: raw,
    } = args;
    check_paths(&raw)?;
    if output.is_some() && (raw.len() != 1 || force) {
        return Err(Error::invalid(
            "--output takes one path after -- and no --force",
        ));
    }
    // Export only reads the repository, so it works beside an unresolved checkout.
    let export = output.is_some() || into.is_some();
    let mut repo = cx.open(!export)?;
    if !lock {
        git::history(&mut repo, false)?;
    }
    // Every file is no list of files, for the lock and for an export.
    let named = specs(&repo, cx.cwd, &raw)?;
    let selected = if named.iter().any(String::is_empty) {
        &[][..]
    } else {
        named.as_slice()
    };
    if output.is_some() && selected.is_empty() {
        return Err(Error::invalid("--output takes one file after --"));
    }
    if let Some(name) = &branch {
        return switch_to(cx, &mut repo, Start::New(name, rev.as_deref()), force);
    }
    // As in Git: without a path this goes to a branch or a commit. With dvn.lock
    // the branches of Git lead, and it puts the files of the revision in place.
    let moves = !lock && !export && raw.is_empty();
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
        return switch_to(cx, &mut repo, start, force);
    }
    if lock {
        // Also if it is refused: the files may be here all the same.
        git::keep_out(&repo).unwrap_or_else(|e| git::warn(&e, cx.json));
        let done = repo.checkout_lock(selected, force)?;
        return cx.say(|paint| done.painted(paint), || done.json());
    }
    // Without a tree, path checkout writes the index to the worktree.
    // Even -f leaves staged changes alone.
    if rev.is_none() && !export && !raw.is_empty() && repo.indexing()? {
        let done = repo.restore_worktree(None, &named)?;
        return cx.say(|paint| done.painted(paint), || done.json());
    }
    let rev = match rev {
        Some(rev) => rev,
        None if !raw.is_empty() => "HEAD".into(),
        None => return Err(Error::invalid("name the commit to take the files from")),
    };
    git::name(&mut repo, [&rev[..]])?;
    if let Some(dest) = into {
        return export_into(cx, &repo, &rev, selected, &dest);
    }
    if let Some(dest) = output {
        return export_file(cx, &repo, &rev, &selected[0], &dest);
    }
    let done = match named.is_empty() {
        true => repo.checkout(&rev, &[], force)?,
        false => repo.restore_from(&rev, &named, force)?,
    };
    cx.say(|paint| done.painted(paint), || done.json())
}

fn export_into(
    cx: Context<'_>,
    repo: &Repo,
    rev: &str,
    selected: &[String],
    dest: &Path,
) -> Result<i32> {
    let (files, bytes) = repo.export_into(rev, selected, dest)?;
    let dest = dest.display().to_string();
    cx.say(
        |paint| {
            format!(
                "{} {}, {} bytes to {dest}\n",
                paint.head(Tone::Good, "wrote"),
                answer::files(files),
                answer::group(bytes)
            )
        },
        || {
            let mut end = json::end();
            end.text("path", &dest)
                .number("files", files)
                .number("bytes", bytes);
            format!("{}\n", end.line())
        },
    )
}

fn export_file(cx: Context<'_>, repo: &Repo, rev: &str, path: &str, dest: &Path) -> Result<i32> {
    if dest.as_os_str() == "-" {
        // The bytes of the file are the whole answer.
        answer(anstream::ColorChoice::Never, false, |_, out| {
            repo.write_revision_file(rev, path, out)
        })?;
        return Ok(0);
    }
    let size = repo.export(rev, path, dest)?;
    let dest = dest.display().to_string();
    cx.say(
        |paint| {
            format!(
                "{} {} bytes to {dest}\n",
                paint.head(Tone::Good, "wrote"),
                answer::group(size)
            )
        },
        || {
            let mut end = json::end();
            format!("{}\n", end.text("path", &dest).number("bytes", size).line())
        },
    )
}
