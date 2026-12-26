---
title: "When dvn says no: error messages and what to do"
description: The most common dvn error messages, such as pending-changes and not-a-repository, with what they mean and what to do next.
sidebar:
  label: When dvn says no
---

An error has a name in brackets, says what is wrong, and often lists commands that help. dvn stops before it changes anything that could be lost. A warning means the command went ahead.

### `not-a-repository`

```text
error[not-a-repository]: this folder is in no repository of dvn
```

The terminal is in the wrong folder, or you haven't run `dvn init` in this one yet. [Go to your project folder](/start/install/#go-to-your-folder) and try again. If you only want to compare two files, you don't need a repository: use [`dvn diff --no-index`](/guide/compare-two-files/).

### `pending-changes`

**If the error says `dvn.lock appeared`**, Git brought in a lock while you had work in dvn. Move the lock outside the project for a moment, run `dvn status --exact` and finish that work. Put the lock back before using Git again. [Keep both the staged version and any later edits](/developers/git/#when-git-brings-in-a-lock).

A file has changes that you haven't saved, and the command would lose them. Check `dvn status` and save the work you want to keep. If you make a new commit, use the original target ID when you retry. `HEAD` has moved. [Go back](/guide/go-back/) explains the other way, `--force`, which destroys them.

If `dvn rm --cached` says the staged version would be lost, you may have changed the file again after `dvn add`. [Check both versions before you stop tracking it](/recipes/stop-tracking-a-file/#if-you-edited-the-file-again).

If you staged a file and then edited it again, `dvn stash` kept both versions. Choose how to bring them back.

- `dvn stash pop --index` puts the staged version back in the index and the later edit in the working folder. It drops the entry on success.
- `dvn stash apply` brings back the working files and keeps the entry. You can then take out the staged version of one file beside your working copy. For the latest stash, use `dvn checkout "stash@{0}^2" --output staged.csv -- data/loans.csv`.

In dvn 0.6.1 and earlier, `dvn stash pop` without `--index` could drop the only copy of the staged version.

### `nothing-staged`

```text
error[nothing-staged]: nothing is staged, and data/loans.csv changed since the last commit
```

`dvn commit -m "..."` saves only what you chose with `dvn add`, and you chose nothing. To save every tracked file as it is now, run `dvn commit -a -m "..."`. [Choose what to save](/guide/staging/) explains the other way.

### `untracked-files`

`dvn commit -a` found no changes to tracked files. On dvn 0.6.0, check `dvn status -s` for `??` because that release gives no warning. If you saved a new file, run `dvn add -- FILE` and then `dvn commit -m "..." -- FILE`. [Choose what to save](/guide/staging/#a-file-under-a-new-name) gives an example.

### `detached-head`

You are on no branch. `dvn symbolic-ref --short HEAD` stops here. A plain `dvn commit` can still save a version here and warns you when it does. Run `dvn switch -c study` to keep it on a [branch](/guide/branches/#look-at-an-old-version-without-a-branch).

### `unmerged`

A merge found a file that both branches changed, and you have not yet said what it should be. dvn wrote nothing into the file: it is as your branch has it. Look at the other version with `dvn diff --theirs`, make the file right or take a side with `dvn restore --theirs PATH`, then `dvn add PATH` and `dvn merge --continue`. [Merge two branches](/guide/merging/) walks through it.

### `merge-in-progress`

A merge is not ended yet, and the command would get in its way. `dvn status` shows what is left. End it with `dvn merge --continue`, or undo it with `dvn merge --abort`.

### `cherry-pick-in-progress` and `rebase-in-progress`

A cherry-pick or a rebase stopped at a file that both sides changed, and the command would get in its way. `dvn status` shows how far it is and what is left. Settle the file as in a merge and run `dvn rebase --continue` or `dvn cherry-pick --continue`. `--skip` leaves that one version out. `--abort` goes back to where you started, with nothing lost.

### `not-fast-forward`

From `dvn push`: a coauthor sent versions that you do not have yet, and your push would drop them. Run `dvn pull`, which brings them and merges them into yours, and push again. From `dvn pull --ff-only` or `dvn merge --ff-only`: both sides have new versions, so run it without `--ff-only`.

### `no-upstream`

`dvn push` or `dvn pull` does not know where this branch goes. Say it once: `dvn push -u origin NAME`. From then on plain `dvn push` and `dvn pull` work on that branch.

### `bare-repository`

You are in a shared repository that has no files of its own. Work in your own copy: `dvn clone FOLDER`.

### `branch-in-use`

From `dvn push`: the repository that you push to has its files on that branch, and a push would change the branch under them. Push to a shared repository made with `dvn init --bare`, or let the owner of that folder run `dvn pull`.

### `other-format`

The two repositories were made with different `--profile` or `--storage` options, so they store the same file differently and cannot exchange versions. Make the new one with `dvn clone`, which takes the options of its source.

### `remote-failed`

dvn could not talk to the repository on the other machine. Read the lines above the error: `ssh` says there if the login failed or the machine was not found. If `ssh` works by itself, check that dvn is installed on that machine: `ssh HOST dvn --version`. Nothing was changed, so run the command again when it works. For a web address: the server was not reached, or the address does not lead to a repository.

### `read-only`

From `dvn push`: you may fetch from this repository and not push to it. The login allows only that, or the web address gives out files and starts no dvn.

### `login-required`

The web server asked for a login and dvn had none to send. dvn gets the login from Git: install Git, and use an address with `https`.

### `login-refused`

The user name or the password is wrong. Git forgets the login that did not work, and the next command asks again.

### `remote-changed`

From `dvn push --force` or `--delete` to a web address: somebody else pushed while yours was under way, and nothing was changed. Run `dvn fetch`, look at what came, and push again.

### `ssh-not-found`

The address of the repository names another machine, and this computer has no `ssh` program. Install OpenSSH, which Windows, macOS and Linux all offer, and run the command again.

### `file-not-found`

A file that you named is not on the disk. Check the name, and the folder that the terminal is in.

In a project with Git, `dvn commit` also says this when a tracked file is gone, and offers both ways out:

- **You deleted it on purpose:** `dvn rm --cached -- data/loans.csv`. Its earlier versions stay in the history.
- **You want it back:** `dvn checkout --force HEAD -- data/loans.csv`.

Without `dvn git on`, look for `missing` under `not staged`. To [bring the file back](/recipes/recover-a-deleted-data-file/), run `dvn restore data/loans.csv`. A `dvn commit -a` would record the deletion.

### `unknown-revision`

There is no version with this name. `dvn log` lists the versions, and `dvn tag` the names you gave.

### `destination-exists`

You asked for a copy with `--output`, and there is already a file with that name. Choose another one.

### `file-changed-during-read`

Another program wrote to the file while dvn read it. Wait until your script has finished, or close the file in the other program, and try again.

### `behind-lock` or `not-held`

These come up in a project with Git, when a co-author changed the data and your computer doesn't have the new files. [dvn and Git](/developers/git/#getting-the-data-of-a-branch) says what to do.

### `forgotten`

Someone removed this content with `dvn forget`. You can still take out a file that remains in the same commit with `dvn checkout REV --output copy.csv -- data/other.csv`.

If the missing version was staged in a stash, `dvn stash apply` can bring back the working files when those are still available. It keeps the stash. In 0.6.1 and earlier, avoid restoring a forgotten version into the index with `--staged`, `reset` or `stash pop --index`. Those commands could record a file whose bytes were gone.

### `bad-lock`

This comes up in a project with Git, after a merge in which you and a co-author both changed the same data file. Git could not decide whose version counts, and left both in `dvn.lock`. dvn prints the commands that take one side. Run one of them, then `dvn checkout --lock`. [Conflicts](/developers/git/#conflicts) has the details.

### `damaged-data`

The disk no longer holds what dvn wrote to it. dvn never gives you wrong data in place of it. Run `dvn fsck` to see which versions are affected, and get the project folder from your backup.

## No error, but not what you expected

**A new file isn't saved.** Look for `??` in `dvn status -s`. Stage the file by name with `dvn add data/loans.csv`, then use `dvn commit -m "Add loans"`. You can repeat both commands [in a script](/recipes/save-a-version-from-a-script/).

**`dvn diff` says `identical` after `dvn add`.** Run `dvn diff --staged` to see the changes waiting for the next commit. Use `dvn diff HEAD` to include edits made after staging.

**`dvn diff` shows nearly every row.** The rows are probably in another order. `dvn diff --key firm,year` pairs them by the columns that identify a row. See [when it shows more than you expect](/guide/see-changes/#when-it-shows-more-than-you-expect).

**`git clean` deleted my data files.** With `dvn git on`, run `dvn checkout --lock` to [restore the files](/recipes/restore-data-after-git-clean/) that dvn holds for this Git commit. Changes you never saved are lost.

**The time in `dvn log` is off by some hours.** It is universal time (UTC), so that it means the same everywhere.

**The terminal doesn't know `dvn`.** Open a new window. If that doesn't help, see [the terminal does not find dvn](/start/install/#the-terminal-does-not-find-dvn).

## Still stuck?

`dvn help diff` explains the command `diff`, and so on for each command. You can also [open an issue](https://github.com/mgao6767/dvn/issues). Please include what you typed and what dvn answered, but none of your data: issues are public.
