//! Remote names and transferring data and history.
use super::{Context, follows_git};
use crate::git;
use clap::{Args, Subcommand};
use dvn_core::{Error, Result, Tone, json};
use std::io;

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

#[derive(Args)]
pub(crate) struct Remote {
    /// Show the address of each
    #[arg(short, long)]
    verbose: bool,
    #[command(subcommand)]
    command: Option<RemoteCommand>,
}

pub(super) fn remote(cx: Context<'_>, args: Remote) -> Result<i32> {
    let Remote { verbose, command } = args;
    let mut repo = cx.open(!matches!(
        command,
        None | Some(RemoteCommand::GetUrl { .. })
    ))?;
    let Some(command) = command else {
        let all = repo.remotes();
        return cx.say(
            |paint| {
                let width = all.iter().map(|(name, _)| name.len()).max().unwrap_or(0);
                let line = |(name, address): &(String, String)| match verbose {
                    true => {
                        format!("{}  {address}\n", paint.strong(&format!("{name:width$}")))
                    }
                    false => format!("{name}\n"),
                };
                all.iter().map(line).collect()
            },
            || {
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
    let (done, name) = match &command {
        RemoteCommand::GetUrl { name } => {
            let key = format!("remote.{name}.url");
            let Some(address) = repo.config_get(&key) else {
                return Err(Error::invalid(format!("there is no remote {name}"))
                    .named("unknown-remote")
                    .next("list the remotes", "dvn remote -v"));
            };
            return cx.say(
                |_| format!("{address}\n"),
                || {
                    let mut end = json::end();
                    end.text("name", name).text("address", &address);
                    format!("{}\n", end.line())
                },
            );
        }
        RemoteCommand::Add { name, address } => {
            repo.remote_add(name, address, cx.cwd)?;
            ("added", name)
        }
        RemoteCommand::SetUrl { name, address } => {
            repo.remote_set_url(name, address, cx.cwd)?;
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
    git::upgraded(&repo, cx.json);
    let address = repo.config_get(&format!("remote.{name}.url"));
    cx.say(
        |paint| {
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
        || {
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

#[derive(Args)]
pub(crate) struct Fetch {
    /// Fetch from every remote
    #[arg(long, conflicts_with = "remote")]
    all: bool,
    /// Drop the names of branches that the remote no longer has
    #[arg(short, long)]
    prune: bool,
    /// The remote [default: the one that the branch follows, or origin]
    #[arg(value_name = "REMOTE")]
    remote: Option<String>,
}

pub(super) fn fetch(cx: Context<'_>, args: Fetch) -> Result<i32> {
    let Fetch { all, prune, remote } = args;
    let mut repo = cx.write()?;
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
    git::upgraded(&repo, cx.json);
    cx.say(
        |paint| done.iter().map(|one| one.painted(paint)).collect(),
        || done.iter().map(|one| one.json()).collect(),
    )
}

#[derive(Args)]
pub(crate) struct Pull {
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
}

pub(super) fn pull(cx: Context<'_>, args: Pull) -> Result<i32> {
    let Pull {
        ff_only: _,
        rebase,
        all,
        remote,
        branch,
    } = args;
    let mut repo = cx.write()?;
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
        git::upgraded(&repo, cx.json);
        cx.say(
            |paint| fetched.painted(paint) + &done.painted(paint),
            || {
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
    git::upgraded(&repo, cx.json);
    cx.say(|paint| done.painted(paint), || done.json())?;
    Ok(match done.merged.end {
        dvn_core::MergeEnd::Conflicts => 1,
        _ => 0,
    })
}

#[derive(Args)]
pub(crate) struct Push {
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
}

pub(super) fn push(cx: Context<'_>, args: Push) -> Result<i32> {
    let Push {
        set_upstream,
        force,
        tags,
        all,
        delete,
        remote,
        branch,
    } = args;
    let mut repo = cx.write()?;
    git::history(&mut repo, true)?;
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
        git::upgraded(&repo, cx.json);
        return cx.say(
            |paint| done.iter().map(|one| one.painted(paint)).collect(),
            || {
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
    git::upgraded(&repo, cx.json);
    cx.say(|paint| done.painted(paint), || done.json())
}

/// The answers are bytes for the program at the other end.
pub(super) fn serve(cx: Context<'_>, path: &str, write: bool) -> Result<i32> {
    dvn_core::answer_remote(path, write, io::stdin(), io::stdout(), cx.limits)?;
    Ok(0)
}

pub(super) fn http_backend(cx: Context<'_>) -> Result<i32> {
    // The request is in the variables of CGI and on the input, and the answer is
    // bytes for the web server.
    let var = |name: &str| std::env::var(name).ok();
    dvn_core::http_backend(&var, io::stdin(), io::stdout(), cx.limits)?;
    Ok(0)
}
