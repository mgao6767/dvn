//! One entry point per command. Keep the arguments and the repository
//! access each command needs alongside its implementation.
mod history;
mod inspect;
mod project;
mod sequence;
mod transfer;
mod worktree;

use crate::{answer, git, tell};
use clap::Subcommand;
use dvn_core::{Error, Limits, Paint, Repo, Result};
use std::{env, path::Path};

#[derive(Subcommand)]
pub(super) enum Command {
    /// Start a repository in the current folder, or in DIR
    Init(project::Init),
    /// Make a repository from another one, with its commits and its files
    #[command(
        long_about = "Make a repository from another one.\n\nThe new repository gets every commit that the branches of the other lead to, and the files of the branch that the other is on. It knows the other as the remote `origin`, and its branch follows the branch there, so `dvn pull` and `dvn push` need no names.\n\nPATH is the folder of a repository, bare or with working files, or `file://` and its path. A repository on another machine is `ssh://HOST/PATH` or `HOST:PATH`: dvn reaches it through `ssh`, and dvn has to be installed there. One on a web server is `https://HOST/PATH`. Where the server starts `dvn http-backend`, dvn fetches from it and pushes to it. Where it only gives out the files, dvn reads them and cannot push. Without DIR the clone goes into a folder of the same name below the current one."
    )]
    Clone(project::Clone),
    /// Stage what files hold for the next commit. With dvn git on, only track them
    Add(worktree::Add),
    /// Delete files and stage that, or with --cached only stop tracking them
    Rm(worktree::Rm),
    /// Show what is staged, what changed and what is not tracked
    Status(inspect::Status),
    /// Record what is staged, or with -a every tracked file as it is
    #[command(
        after_long_help = "After a script writes the file, on every run:\n  dvn add loans.dta\n  dvn commit -m \"Update loans\"\n\nTo save changes and removals of all tracked files:\n  dvn commit -am \"Correct rates\""
    )]
    Commit(worktree::Commit),
    /// List the commits, the newest first
    #[command(
        after_help = "Follow one row through the commits that changed it:\n  dvn log --key loan=2 --columns rate -- loans.csv\n  dvn log --key loan=2,year=2024 -- loans.dta"
    )]
    Log(history::Log),
    /// Show the columns and some rows of a file, from the disk or from a commit
    #[command(after_long_help = inspect::SHOW)]
    Show(inspect::ShowArgs),
    /// Show what differs between the working files and a commit, two commits, or any two files
    #[command(after_long_help = inspect::DIFF)]
    Diff(inspect::DiffArgs),
    /// Print the branch that HEAD names. On no branch the command fails
    SymbolicRef(history::SymbolicRef),
    /// List the branches, or make, rename or delete one
    Branch(history::Branch),
    /// Go to another branch, and put its files in place
    Switch(worktree::Switch),
    /// Make working files what the index has, or the index what a commit has
    Restore(worktree::Restore),
    /// Bring the commits of another branch into this one
    #[command(
        long_about = "Bring the commits of another branch, a tag or a commit into the branch of HEAD.\n\nThe branch moves forward if it can. Otherwise each file that only one side changed is taken from that side, and a commit with two parents is made. Files are compared as a whole, by their IDs, and no content is read.\n\nA file that both sides changed is unmerged. dvn writes nothing into it: it stays as this branch has it. `dvn status` lists such files, and `dvn diff --theirs` shows what the other side has. Make each file right, or take a side whole with `dvn restore --ours PATH` or `--theirs`, then `dvn add PATH` and `dvn merge --continue`. `dvn merge --abort` goes back to before the merge."
    )]
    Merge(sequence::Merge),
    /// Move the branch to a commit, or take files out of the next commit
    Reset(worktree::Reset),
    /// Go to a branch or a commit, restore files, or export them with --output and --into
    #[command(after_long_help = worktree::CHECKOUT)]
    Checkout(worktree::Checkout),
    /// List the names of commits, or give one a name
    Tag(history::Tag),
    /// Connect with the Git repository around this one, so that code and data stay together
    #[command(after_long_help = project::GIT)]
    Git(project::Git),
    /// Undo what a commit changed, with a new commit
    Revert(sequence::Revert),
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
    CherryPick(sequence::CherryPick),
    /// Put the commits of this branch after another commit
    #[command(
        long_about = "Put the commits of this branch after another commit.\n\nThe commits that lead to HEAD and not to UPSTREAM are applied one after the other, each as a new commit, after UPSTREAM or after the commit that --onto names. Then the branch names the last of them. The old commits stay in the repository for as long as the reflog names them. Merges are left out: what they brought in is applied commit by commit.\n\nIf a commit changed a file that was changed there as well, the rebase stops: settle the file as in a merge, with `dvn add`, and go on with --continue. A branch that others have fetched should not be rebased: they have the old commits."
    )]
    Rebase(sequence::Rebase),
    /// Put aside what is not committed, and bring it back later
    #[command(
        args_conflicts_with_subcommands = true,
        long_about = "Put aside what is not committed, and bring it back later.\n\nWithout a command, or with `push`, what the index and the tracked working files hold beside the last commit is stored, and both are made what the commit has. `pop` brings the newest entry back and drops it, `apply` keeps it. STASH is `stash@{N}` or N, and 0 is the newest.\n\nAn entry is brought back by file. If a file changed in the stash and in the commits since, nothing is applied: `dvn stash branch NAME` goes on where the stash was made."
    )]
    Stash(sequence::Stash),
    /// List where HEAD was, the newest first
    #[command(
        long_about = "List where HEAD was, the newest first.\n\nEvery commit, switch, reset, merge, cherry-pick and rebase moves HEAD, and each move is written down. `HEAD@{N}` is a revision: the commit that HEAD was at N moves ago. A commit that no branch leads to any more stays in the repository while an entry names it, so `dvn reset --hard HEAD@{1}` undoes the last move. `dvn reflog BRANCH` lists where a branch was, and `BRANCH@{N}` is the commit that it was at N moves ago.\n\n`dvn gc` lets entries go that are older than 90 days, or than 30 days if the commit of HEAD does not come from theirs. A repository that follows Git keeps no reflog: Git's own says where the project was."
    )]
    Reflog(history::Reflog),
    /// List the repositories that this one exchanges commits with, or name one
    Remote(transfer::Remote),
    /// Bring the commits of a remote, and note where its branches are
    #[command(
        long_about = "Bring the commits of a remote, and note where its branches are.\n\nEvery commit that a branch of the remote leads to and that is not here is copied, with its files, and each chunk is checked against its ID. Then `REMOTE/BRANCH` names where each branch of the remote is, for all of them in one step. No working file and no branch of this repository changes: `dvn merge REMOTE/BRANCH` or `dvn pull` does that.\n\nWithout REMOTE it is the remote that the branch of HEAD follows, or `origin`.\n\nWith dvn.lock, fetch the data histories and merge branches in Git. Use `dvn checkout --lock` to put the files in place."
    )]
    Fetch(transfer::Fetch),
    /// Fetch and fast-forward this branch, or rebase it with --rebase
    #[command(
        long_about = "Fetch the branch this one follows, or the branch named on the command line.\n\nA pull moves the branch forward when it can. If both branches have new commits, choose `dvn pull --rebase` to replay yours or `dvn merge origin/main` to merge the fetched branch."
    )]
    Pull(transfer::Pull),
    /// Send the commits of a branch to a remote, and move the branch there
    #[command(
        long_about = "Send the commits of a branch to a remote, and move the branch there.\n\nThe branch there moves only forward: if it has commits that are not here, the push stops. Fetch and review the incoming branch before merging it. A branch that the other repository has its working files on is not moved either, so push to a bare repository.\n\nWithout names it is the branch of HEAD and the branch that it follows. `dvn push -u REMOTE BRANCH` sends a branch for the first time and lets it follow.\n\nWith dvn.lock, `dvn push [REMOTE]` sends the current Git branch's data history to a bare repository. Earlier files, messages and both sides of merges go with it. Fetch with dvn and merge in Git."
    )]
    Push(transfer::Push),
    /// Show or set who makes the commits of this repository
    #[command(
        long_about = "Show or set who makes the commits of this repository.\n\n`dvn config user.name \"Ada Lovelace\"` and `dvn config user.email ada@example.org` set it, `dvn config user.name` shows it, and `--unset` takes it away. Without it, the author is the one that Git has, as before. The variable DVN_AUTHOR comes before both.\n\n`--list` shows every setting under the name that Git has for it: the remotes, and which branch follows which."
    )]
    Config(project::Config),
    /// Check every stored byte
    #[command(name = "fsck", alias = "verify")]
    Verify(project::Verify),
    /// Finish or undo a checkout that was interrupted
    Recover,
    /// Remove what is no longer needed
    Gc(project::Gc),
    /// Take old versions of files out of the history for good
    #[command(
        long_about = "Remove old versions of these files from the history for good. The current commit, local branch tips, staged files and dvn.lock keep their content. Tags and stashes do not protect it.\n\nCommit the file as it should stay, or take it out with `dvn rm --cached` and commit. Then preview what would go, including copies under other names and in the stash. Commits keep their IDs and the names and sizes of the files.\n\nWithout --force this only lists what would be forgotten. The working files are never touched."
    )]
    Forget(project::Forget),
    /// Write what a web server needs to give this repository out, as in Git
    #[command(
        long_about = "Write what a web server needs to give this repository out, as in Git.\n\nA repository can be cloned and fetched from over HTTPS wherever a web server gives out its files: `dvn clone https://HOST/PATH`. Such a server lists no folder, so the tags are also in one file with a fixed name, `info/tags`. dvn keeps that file by itself whenever a tag or a branch changes, and this command writes it for a repository whose tags a dvn from before 0.6 has changed. It prints nothing."
    )]
    UpdateServerInfo,
}

impl Command {
    pub(super) fn execute(self, cwd: &Path, limits: Limits, json: bool) -> Result<i32> {
        let cx = Context { cwd, limits, json };
        // Use the same decision for the operation and any paths in its advice.
        let local = match &self {
            Self::Show(args) => cwd.join(&args.file).exists(),
            Self::Diff(args) => args.files.is_some(),
            _ => false,
        };
        match self {
            Command::Init(args) => project::init(cx, args),
            Command::Clone(args) => project::clone(cx, args),
            Command::Add(args) => worktree::add(cx, args),
            Command::Rm(args) => worktree::rm(cx, args),
            Command::Status(args) => inspect::status(cx, args),
            Command::Commit(args) => worktree::commit(cx, args),
            Command::Log(args) => history::log(cx, args),
            Command::Show(args) => inspect::show(cx, args, local),
            Command::Diff(args) => inspect::diff(cx, args),
            Command::SymbolicRef(args) => history::symbolic_ref(cx, args),
            Command::Branch(args) => history::branch(cx, args),
            Command::Switch(args) => worktree::switch(cx, args),
            Command::Restore(args) => worktree::restore(cx, args),
            Command::Merge(args) => sequence::merge(cx, args),
            Command::Reset(args) => worktree::reset(cx, args),
            Command::Checkout(args) => worktree::checkout(cx, args),
            Command::Tag(args) => history::tag(cx, args),
            Command::Git(args) => project::git(cx, args),
            Command::Revert(args) => sequence::revert(cx, args),
            Command::UploadPack { path } => transfer::serve(cx, &path, false),
            Command::ReceivePack { path } => transfer::serve(cx, &path, true),
            Command::HttpBackend => transfer::http_backend(cx),
            Command::CherryPick(args) => sequence::cherry_pick(cx, args),
            Command::Rebase(args) => sequence::rebase(cx, args),
            Command::Stash(args) => sequence::stash(cx, args),
            Command::Reflog(args) => history::reflog(cx, args),
            Command::Remote(args) => transfer::remote(cx, args),
            Command::Fetch(args) => transfer::fetch(cx, args),
            Command::Pull(args) => transfer::pull(cx, args),
            Command::Push(args) => transfer::push(cx, args),
            Command::Config(args) => project::config(cx, args),
            Command::Verify(args) => project::verify(cx, args),
            Command::Recover => project::recover(cx),
            Command::Gc(args) => project::gc(cx, args),
            Command::Forget(args) => project::forget(cx, args),
            Command::UpdateServerInfo => project::update_server_info(cx),
        }
        .map_err(|e| crate::advise(cwd, local, e))
    }
}

/// Settings shared by commands. Opening the repository is left to the
/// command: some invocations only use files on disk or speak a protocol.
#[derive(Clone, Copy)]
struct Context<'a> {
    cwd: &'a Path,
    limits: Limits,
    json: bool,
}

impl Context<'_> {
    fn open(self, writer: bool) -> Result<Repo> {
        let repo = Repo::open_with(self.cwd, writer, self.limits)?;
        // The command at hand does not depend on it, and init has said what stands in the way.
        let _ = git::shelter(repo.root());
        if let Some(warning) = repo.warning() {
            match self.json {
                true => eprintln!("{}", warning.warning_json()),
                false => tell(|paint| warning.warning_painted(paint)),
            }
        }
        Ok(repo)
    }
    fn read(self) -> Result<Repo> {
        self.open(false)
    }
    fn write(self) -> Result<Repo> {
        self.open(true)
    }
    fn say(
        self,
        text: impl FnOnce(Paint) -> String,
        lines: impl FnOnce() -> String,
    ) -> Result<i32> {
        answer(anstream::ColorChoice::Auto, !self.json, |color, out| {
            let text = if self.json {
                lines()
            } else {
                text(Paint(color))
            };
            Ok(out.write_all(text.as_bytes())?)
        })?;
        Ok(0)
    }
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

fn paths(repo: &Repo, cwd: &Path, raw: &[String]) -> Result<Vec<String>> {
    raw.iter().map(|s| repo.path(cwd, s)).collect()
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

/// A list of paths that turned out empty must not stand for everything.
fn check_paths(paths: &[String]) -> Result<()> {
    if paths.is_empty() && env::args_os().any(|arg| arg == "--") {
        return Err(Error::invalid("no path follows --"));
    }
    Ok(())
}

fn follows_git(why: &str) -> Error {
    Error::invalid(format!("this repository follows Git: {why}")).named("follows-git")
}
