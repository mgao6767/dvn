//! Reading history and managing branch and tag names.
use super::{Context, Names, flat, history_paths};
use crate::{answer, git};
use clap::{Args, Subcommand};
use dvn_core::{Error, Result, ShowOptions, json};

#[derive(Args)]
pub(crate) struct Log {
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
}

pub(super) fn log(cx: Context<'_>, args: Log) -> Result<i32> {
    let Log {
        limit,
        oneline,
        graph,
        key,
        columns,
        sheet,
        rev,
        paths: raw,
    } = args;
    let mut repo = cx.read()?;
    git::history(&mut repo, false)?;
    let limit = limit.or((!cx.json).then_some(20));
    let paths = history_paths(&repo, cx.cwd, &raw)?;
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
        Some(n) if oneline && !cx.json && row.is_none() => {
            repo.log_page(rev.as_deref(), n, &paths, &tips, graph)?
        }
        _ => repo.log_matching(rev.as_deref(), limit, &paths, &tips, row, graph && !cx.json)?,
    };
    cx.say(
        |paint| match oneline {
            _ if log.all == 0 && !key.is_empty() => "no changes for this key\n".into(),
            _ if log.all == 0 && rev.as_ref().is_some_and(|r| r.contains("..")) => {
                "no commits in this range\n".into()
            }
            true => log.oneline(paint),
            false => log.painted(paint),
        },
        || log.json(),
    )
}

#[derive(Args)]
pub(crate) struct Branch {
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
}

pub(super) fn branch(cx: Context<'_>, args: Branch) -> Result<i32> {
    let Branch {
        delete,
        force_delete,
        rename,
        all,
        upstream,
        unset_upstream,
        names,
        ..
    } = args;
    let mut repo = cx.open(!names.is_empty() || upstream.is_some() || unset_upstream)?;
    let usage = |why: &str| Err(Error::invalid(why));
    if upstream.is_some() || unset_upstream {
        let name = match &names[..] {
            [] => None,
            [name] => Some(&name[..]),
            _ => return usage("name one branch: dvn branch -u REMOTE/BRANCH [NAME]"),
        };
        let branch = repo.set_upstream(name, upstream.as_deref())?;
        git::upgraded(&repo, cx.json);
        return cx.say(
            |paint| {
                let name = paint.strong(&branch);
                match &upstream {
                    Some(upstream) => format!("{name} now follows {upstream}\n"),
                    None => format!("{name} follows no branch any more\n"),
                }
            },
            || {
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
            return cx.say(
                |paint| answer::branches(&list, &head, paint),
                || answer::branches_json(&list, &head),
            );
        }
        (true, _, [name]) => ("deleted", repo.branch_delete(name, force_delete)?),
        (true, ..) => return usage("name the one branch to delete: dvn branch -d NAME"),
        (_, true, [new]) => ("renamed", repo.branch_rename(None, new)?),
        (_, true, [old, new]) => ("renamed", repo.branch_rename(Some(old), new)?),
        (_, true, _) => return usage("give the new name: dvn branch -m [OLD] NEW"),
        (_, _, [name]) => ("created", repo.branch(name, None)?),
        (_, _, [name, rev]) => ("created", repo.branch(name, Some(rev))?),
        _ => {
            return usage("a new branch takes a name and one revision: dvn branch NAME [REV]");
        }
    };
    git::upgraded(&repo, cx.json);
    cx.say(
        |paint| answer::branched(&branch, done, paint),
        || answer::branched_json(&branch, done),
    )
}

#[derive(Args)]
pub(crate) struct Tag {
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
}

pub(super) fn tag(cx: Context<'_>, args: Tag) -> Result<i32> {
    let Tag {
        delete, name, rev, ..
    } = args;
    let mut repo = cx.open(delete.is_some() || name.is_some())?;
    git::history(&mut repo, false)?;
    if let Some(name) = delete {
        let tag = repo.untag(&name)?;
        return cx.say(
            |paint| answer::tagged(&tag, false, paint),
            || answer::tagged_json(&tag, false),
        );
    }
    let Some(name) = name else {
        let all = repo.tags()?;
        return cx.say(
            |paint| answer::tags(&all, paint),
            || answer::tags_json(&all),
        );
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
    cx.say(
        |paint| answer::tagged(&tag, true, paint),
        || answer::tagged_json(&tag, true),
    )
}

#[derive(Args)]
pub(crate) struct SymbolicRef {
    /// Leave off refs/heads/
    #[arg(long)]
    short: bool,
    /// On no branch, say nothing and exit with 1
    #[arg(short, long)]
    quiet: bool,
    /// The name to read
    #[arg(value_parser = ["HEAD"])]
    name: String,
}

pub(super) fn symbolic_ref(cx: Context<'_>, args: SymbolicRef) -> Result<i32> {
    let SymbolicRef { short, quiet, .. } = args;
    let repo = cx.read()?;
    let branch = match repo.symbolic_head() {
        Ok(branch) => branch,
        Err(e) if quiet && e.name == "detached-head" => {
            if cx.json {
                cx.say(
                    |_| String::new(),
                    || json::end().raw("branch", "null").line() + "\n",
                )?;
            }
            return Ok(1);
        }
        Err(e) => return Err(e),
    };
    cx.say(
        |_| match short {
            true => format!("{branch}\n"),
            false => format!("refs/heads/{branch}\n"),
        },
        || json::end().text("branch", branch).line() + "\n",
    )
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

#[derive(Args)]
pub(crate) struct Reflog {
    #[command(subcommand)]
    command: Option<ReflogCommand>,
    /// How many entries to list [default: all]
    #[arg(short = 'n', long = "max-count", value_name = "N")]
    limit: Option<u64>,
    /// A branch of this repository, for where it was [default: HEAD]
    #[arg(value_name = "BRANCH")]
    name: Option<String>,
}

pub(super) fn reflog(cx: Context<'_>, args: Reflog) -> Result<i32> {
    let Reflog {
        command,
        limit,
        name,
    } = args;
    let mut repo = cx.open(matches!(command, Some(ReflogCommand::Expire { .. })))?;
    match command {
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
            cx.say(
                |_| match gone {
                    0 => "no entry was old enough to go\n".to_string(),
                    1 => "1 entry of the reflog is gone\n".to_string(),
                    n => format!("{n} entries of the reflog are gone\n"),
                },
                || {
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
            cx.say(
                |paint| dvn_core::reflog(&all, &name, paint),
                || dvn_core::reflog_json(&all),
            )
        }
    }
}
