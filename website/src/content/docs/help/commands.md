---
title: All dvn commands
description: Every dvn command in one line each, the ways to name a version, and what the colours in the answers mean.
sidebar:
  label: All commands
---

`dvn help diff` explains the command `diff` with all its options, and so on for each one.

## Every day

| Command | What it does |
|---|---|
| `dvn status` | Say what is staged, which files changed and which are not tracked |
| `dvn status -sb` | Show the branch and a short list of changes. `??` marks untracked files |
| `dvn diff` | Show the rows and columns that changed and are not staged |
| `dvn diff --staged` | Show what is staged for the next version |
| `dvn add -u` | Stage every tracked file that changed: the next version takes them as they are now |
| `dvn commit -m "Note"` | Save a version of what is staged |
| `dvn commit -am "Note"` | Save changes and removals of all tracked files. Add new files first |
| `dvn commit -m "Note" -- FILE` | Save a new version of this file only |
| `dvn log` | List the versions, the latest first |
| `dvn log -- FILE` | List the versions that changed this file |

## Start

| Command | What it does |
|---|---|
| `dvn init` | Look after this folder from now on |
| `dvn add FOLDER` | Stage new and changed files in the folder and removals of tracked files. Ignored new files stay out |
| `dvn add FILE` | Track one file, and stage it |
| `dvn add -A` | Stage every file, and the removal of tracked files that are gone |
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
| `dvn restore FILE` | Restore a missing file or discard unstaged edits. Uses the staged copy if there is one |
| `dvn restore --staged FILE` | Unstage the changes to a file. The copy on disk stays as it is |
| `dvn reset` | Take everything out of the next version. The files stay as they are |
| `dvn reset --hard VERSION` | Go back to a version on this branch. Changes that are not committed are lost |
| `dvn revert HEAD` | Undo the last commit with a new one |
| `dvn commit --amend -m "..."` | Replace the last version: fix its message, or add what you forgot |
| `dvn stash` | Put aside what you have not saved yet, to get a clean folder for a moment |
| `dvn stash pop` | Bring back the working files and drop the stash. Add `--index` to bring back [what was staged as well](/help/problems/#pending-changes) |
| `dvn stash apply` | Bring back the working files and keep the stash |
| `dvn stash push FILE` | Put aside only that file |
| `dvn stash -p` | Choose files one by one. Each choice covers the staged version and the working file. Add `-u` to include untracked files |
| `dvn reflog` | List every place you were, the newest first. `dvn reflog main` lists where a branch was |
| `dvn branch rescue "HEAD@{1}"` | Keep the previous position under a new name without changing your files. Check `dvn reflog` first |

## Branches

| Command | What it does |
|---|---|
| `dvn switch -c NAME` | Start a branch, to try something beside the main line |
| `dvn switch NAME` | Go to a branch. Its files are put in place. `dvn switch -` goes back to the one before |
| `dvn merge NAME` | Bring the versions of another branch into this one |
| `dvn diff --theirs` | In a merge, compare a file that both branches changed with the other branch's version |
| `dvn restore --theirs PATH` | In a merge, take the other branch's version of such a file. `--ours` takes this branch's |
| `dvn merge --continue` | End a merge once each such file is settled with `dvn add PATH` |
| `dvn merge --abort` | Undo a merge that is not ended |
| `dvn cherry-pick VERSION` | Apply what one version changed, on the branch you are on |
| `dvn rebase main` | Put the versions of your branch after those of `main` |
| `dvn rebase -i main` | The same, with a list in your editor: join versions with `squash` or `fixup`, leave one out with `drop`, change one with `edit`, or put them in another order |
| `dvn rebase --continue` | Go on once a file that both sides changed is settled with `dvn add PATH`. `--skip` leaves that version out, `--abort` goes back. The same for `cherry-pick` |
| `dvn branch` | List the branches |
| `dvn symbolic-ref --short HEAD` | Print the current branch. On no branch it fails. With `-q` it then says nothing and exits with 1 |
| `dvn branch -d NAME` | Remove a branch whose versions the branch you are on has. `-D` removes any |

## Share

| Command | What it does |
|---|---|
| `dvn init --bare FOLDER` | Make a shared repository without files of its own, for a group to send versions to |
| `dvn clone FOLDER` | Make your own copy of a repository, with its versions and files. `HOST:FOLDER` names one on a server that you reach with `ssh`, and `https://...` one behind a web server or published on a website. `-b NAME` starts on another branch |
| `dvn remote add NAME ADDRESS` | Give another repository a name, to push to it and pull from it |
| `dvn push` | Send your versions to the repository that you cloned |
| `dvn pull` | Bring the versions of the others and merge them into yours |
| `dvn pull --rebase` | Bring them and put your versions after theirs, without a merge |
| `dvn push --all` | Send every branch, not only the one you are on |
| `dvn fetch` | Bring them without changing your files |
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
| `dvn git on` | Tie Git commits to their data. Once in each clone, with no `dvn init` before |
| `dvn git off` | Stop that |
| `dvn status --lock` | Say whether the data is that of the code |
| `dvn checkout --lock` | Bring the data that belongs to the code |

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
| `HEAD~1`, `HEAD~2` | One or two before it |
| `34a2a329` | The one whose ID begins like this. Use at least 8 characters |
| `submitted` | The one with this tag |
| `main`, `winsorised` | The latest version of that branch |
| `HEAD@{1}`, `main@{1}` | Where you, or a branch, were one move ago |
| `data:7c1d0e94` | The version with this data ID |
| `git:main` | The data that belongs to this branch, tag or commit of Git |

## What the colours mean

| Colour | Meaning |
|---|---|
| Green | New, or in order |
| Yellow | Changed, or worth a look. The IDs of versions are yellow too |
| Red | Gone or wrong. A suggested command in red destroys something |
| Bold | Read this first |
| Grey | Details that can wait |

The words say the same without colours. If you don't want them, add `--color never` to a command, or set the environment variable `NO_COLOR` to `1` to turn them off for good. Files and other programs that receive the text never get colours.
