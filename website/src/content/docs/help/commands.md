---
title: All dvn commands
description: Every dvn command in one line each, the ways to name a version, and what the colours in the answers mean.
sidebar:
  label: All commands
---

Run `dvn help diff` to see every option for `diff`. Replace `diff` with any command below.

## Every day

| Command | What it does |
|---|---|
| `dvn status` | Say what is staged, which files changed and which are not tracked |
| `dvn status -sb` | Show the branch and a short list of changes. `??` marks untracked files |
| `dvn diff` | Show the rows and columns that changed and are not staged |
| `dvn diff --staged` | Show what is staged for the next version |
| `dvn add -u` | Stage changes and removals of tracked files |
| `dvn commit -m "Note"` | Save a version of what is staged |
| `dvn commit -am "Note"` | Save changes and removals of tracked files. Run `dvn add FILE` first for a new file. |
| `dvn commit -m "Note" -- FILE` | Save a new version of this file only |
| `dvn log` | List the versions, the latest first |
| `dvn log --graph` | Draw branches and merges beside the commit details |
| `dvn log --graph --oneline` | See the same graph with short IDs and commit subjects |
| `dvn log -- FILE` | Follow this file through the commits that changed it. At a merge that kept a parent's file, follow that parent |
| `dvn log --key loan=1004 --columns rate -- loans.csv` | See when the rate on loan 1004 changed, even if the rows moved |

## Start

| Command | What it does |
|---|---|
| `dvn init` | Look after this folder from now on |
| `dvn add FOLDER` | Stage new and changed files in the folder and removals of tracked files. Ignored new files stay out |
| `dvn add FILE` | Track one file, and stage it |
| `dvn add -A` | Stage new files, changes and removals across the repository |
| `dvn add -A -- data` | Stage new files, changes and removals only under `data/` |
| `dvn rm FILE` | Delete a file, and stage that. Its earlier versions stay |
| `dvn rm --cached FILE` | Stop tracking a file. The file and its earlier versions stay |

A file named `.dvnignore`, written like a `.gitignore`, names files that `dvn status` and `dvn add FOLDER` leave out. `dvn add -f FILE` adds such a file all the same.

## Look

| Command | What it does |
|---|---|
| `dvn show FILE` | Show the columns and the first rows |
| `dvn show VERSION` | Show a version and what it changed |
| `dvn show HEAD~1:FILE` | Look inside the file one project commit ago |
| `dvn diff HEAD` | Compare your files with the last version, staged or not |
| `dvn diff HEAD~1 HEAD` | Compare two versions |
| `dvn diff --no-index OLD NEW` | Compare any two files |

## Go back

| Command | What it does |
|---|---|
| `dvn checkout VERSION --output NEW -- FILE` | Write an earlier version to a new file |
| `dvn checkout VERSION --into FOLDER` | Write all files of a version into a folder |
| `dvn checkout VERSION -- FILE` | Put an earlier version back in place, and stage it |
| `dvn checkout -- FILE` | Discard unstaged edits to this file. Keep the version you staged |
| `dvn restore FILE` | Restore a missing file or discard unstaged edits. Uses the staged copy if there is one |
| `dvn restore --staged FILE` | Unstage the changes to a file. The copy on disk stays as it is |
| `dvn reset` | Take everything out of the next version. The files stay as they are |
| `dvn reset --hard VERSION` | Go back to a version on this branch. Changes that are not committed are lost |
| `dvn revert HEAD` | Undo the last commit with a new one |
| `dvn commit --amend -m "..."` | Replace the last version: fix its message, or add what you forgot |
| `dvn stash` | Put aside what you have not saved yet, to get a clean folder for a moment |
| `dvn stash pop` | Bring it back |
| `dvn stash push FILE` | Put aside only that file. `dvn stash -p` asks for each changed file |
| `dvn reflog` | List every place you were, the newest first. `dvn reflog main` lists where a branch was |
| `dvn branch rescue "HEAD@{1}"` | Keep the previous position under a new name without changing your files. Check `dvn reflog` first |

## Branches

| Command | What it does |
|---|---|
| `dvn switch -c NAME` | Start a branch, to try something beside the main line |
| `dvn switch NAME` | Go to a branch. Its files are put in place. `dvn switch -` goes back to the one before |
| `dvn log main..NAME` | List the commits on NAME that main lacks |
| `dvn log main...NAME` | List the commits unique to either branch |
| `dvn diff main...NAME` | Review the changes on NAME since the branches split |
| `dvn log HEAD^2` | Follow the incoming side of a merge at HEAD |
| `dvn merge NAME` | Bring the versions of another branch into this one |
| `dvn diff --theirs` | In a merge, compare a file that both branches changed with the other branch's version |
| `dvn restore --theirs PATH` | In a merge, take the other branch's version of such a file. `--ours` takes this branch's |
| `dvn merge --continue` | End a merge once each such file is settled with `dvn add PATH` |
| `dvn merge --abort` | Undo a merge that is not ended |
| `dvn cherry-pick VERSION` | Apply one change here. If it is already present, use `dvn cherry-pick --skip` to go on |
| `dvn rebase main` | Put the versions of your branch after those of `main` |
| `dvn rebase -i main` | The same, with a list in your editor: join versions with `squash` or `fixup`, leave one out with `drop`, change one with `edit`, or put them in another order |
| `dvn rebase --continue` | Go on once a file that both sides changed is settled with `dvn add PATH`. `--skip` leaves that version out, `--abort` goes back. The same for `cherry-pick` |
| `dvn branch` | List the branches |
| `dvn symbolic-ref --short HEAD` | Print the current branch. On no branch it fails. With `-q` it then says nothing and exits with 1 |
| `dvn branch -d NAME` | Remove a branch whose upstream contains its tip. Without a known upstream, dvn checks `HEAD`. `-D` bypasses that check |

## Share

[Practice pushing and pulling in two folders](/tutorials/share-changes/) or [set up a shared repository](/guide/coauthors/).

| Command | What it does |
|---|---|
| `dvn init --bare FOLDER` | Make a shared repository without files of its own, for a group to send versions to |
| `dvn clone FOLDER` | Make your own copy of a repository, with its versions and files. `HOST:FOLDER` names one on a server that you reach with `ssh`, and `https://...` one behind a web server or published on a website. `-b NAME` starts on another branch |
| `dvn remote add NAME ADDRESS` | Give another repository a name, to push to it and pull from it |
| `dvn push` | Send commits on the current branch to its remote. Use `dvn push -u origin main` the first time you publish `main` |
| `dvn pull` | Fetch and fast-forward. If both sides have new commits, review them and choose `dvn merge origin/main` or `dvn pull --rebase` |
| `dvn pull --rebase` | Bring them and put your versions after theirs, without a merge |
| `dvn push --all` | Send every branch, not only the one you are on |
| `dvn fetch` | Download new commits without changing your working files |
| `dvn remote -v` | List the repositories that this one exchanges versions with |
| `dvn update-server-info` | Write the list of names that a website needs. dvn does this by itself, so you need it only for a repository that an older dvn changed |
| `dvn config user.name "NAME"` | Say who makes the versions here. Also `user.email` |

## Names

| Command | What it does |
|---|---|
| `dvn tag NAME` | Name the current commit. Save your changes first |
| `dvn tag` | List the names |
| `dvn tag -d NAME` | Delete a name. The version stays |

## With Git

| Command | What it does |
|---|---|
| `dvn git on` | Tie Git commits to their data. Run once in each Git clone. You can skip `dvn init` |
| `dvn git off` | Stop linking new Git commits to data versions |
| `dvn status --lock` | Check whether the files match the version in `dvn.lock` |
| `dvn checkout --lock` | Restore the version named in `dvn.lock` |
| `dvn status --exit-code git:HEAD` | Check that every input matches the committed lock |
| `dvn push` | Send the current Git branch's data history to a separate data remote |
| `dvn fetch` | Bring the data histories without changing files |
| `dvn log git:submitted..git:main` | Read the data commits between a Git tag and a Git branch |
| `dvn show git:submitted` | See the data commit at the Git tag and what it changed |

Use Git to switch branches and merge. See [sharing a branch with a co-author](/guide/coauthors/#share-the-history-of-a-git-branch).

With `dvn git on`, Git has the staging area of the project. `dvn add` only tracks files, `dvn commit -m "Note"` saves all tracked files as they are now, and what stages or unstages, such as `dvn add -u`, `dvn reset` and `--staged`, answers `follows-git`.

## Look after the history

| Command | What it does |
|---|---|
| `dvn fsck` | Check every stored version |
| `dvn gc --dry-run` | Preview unused space. `dvn gc` can expire old reflog entries and remove commits no longer reachable |
| `dvn forget FILE` | List the old versions of a file that would be taken out for good. `--force` does it |
| `dvn recover` | Put things in order after an interruption. The next command does this by itself |

## How to name a version

| Name | Which version |
|---|---|
| `HEAD` | The current commit, usually the latest on your branch |
| `HEAD~1`, `HEAD~2` | One or two steps back along the first parent |
| `HEAD^2`, `34a2a329^2` | The second parent of the merge at HEAD or at the given commit |
| `34a2a329` | The one whose ID begins like this. Use at least 8 characters |
| `submitted` | The one with this tag |
| `main`, `winsorised` | The latest version of that branch |
| `HEAD@{1}`, `main@{1}` | Where you, or a branch, were one move ago |
| `@{u}` | The upstream of your branch, such as `origin/main` |
| `@{-1}` | The previous checkout. Use `dvn checkout -` to go back |
| `ORIG_HEAD` | The previous tip after a reset, merge or rebase that moved your branch |
| `data:7c1d0e94` | The version with this data ID |
| `git:main` | The data that belongs to this branch, tag or commit of Git |

In PowerShell, quote names that contain braces. For example, `dvn log --oneline 'HEAD..@{u}'` shows which commits you have yet to take from your upstream.

## What the colours mean

| Colour | Meaning |
|---|---|
| Green | New, or in order |
| Yellow | Changed, or worth a look. The IDs of versions are yellow too |
| Red | Gone or wrong. A suggested command in red destroys something |
| Bold | Read this first |
| Grey | Details that can wait |

The words say the same without colours. If you don't want them, add `--color never` to a command, or set the environment variable `NO_COLOR` to `1` to turn them off for good. Files and other programs that receive the text never get colours.
