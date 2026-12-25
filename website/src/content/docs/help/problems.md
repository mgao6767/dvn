---
title: "When rdv says no: error messages and what to do"
description: The most common rdv error messages, such as pending-changes and not-a-repository, with what they mean and what to do next.
sidebar:
  label: When rdv says no
---

An error has a name in brackets, says what is wrong, and often lists commands that help. rdv stops before it changes anything that could be lost.

### `not-a-repository`

```text
error[not-a-repository]: this folder is in no repository of rdv
```

The terminal is in the wrong folder, or you haven't run `rdv init` in this one yet. [Go to your project folder](/start/install/#go-to-your-folder) and try again. If you only want to compare two files, you don't need a repository: use [`rdv diff --files`](/guide/compare-two-files/).

### `pending-changes`

A file has changes that you haven't saved, and the command would write over them. Save them with `rdv commit -m "..."`, and run the command again. [Go back](/guide/go-back/) explains the other way, `--force`, which destroys them.

### `file-not-found`

A file that belongs to the history is not on the disk any more. rdv offers both ways out:

- **You deleted it on purpose:** `rdv rm --cached -- data/loans.csv`. Its earlier versions stay in the history.
- **You want it back:** `rdv checkout --force HEAD -- data/loans.csv`.

### `unknown-revision`

There is no version with this name. `rdv log` lists the versions, and `rdv tag` the names you gave.

### `destination-exists`

You asked for a copy with `--output`, and there is already a file with that name. Choose another one.

### `file-changed-during-read`

Another program wrote to the file while rdv read it. Wait until your script has finished, or close the file in the other program, and try again.

### `behind-lock` or `not-held`

These come up in a project with Git, when a co-author changed the data and your computer doesn't have the new files. [rdv and Git](/developers/git/#getting-the-data-of-a-branch) says what to do.

### `forgotten`

You asked for a version that someone took out of the history on purpose with `rdv forget`, because the data had to be destroyed. The history still knows that it existed, but the content is gone and can't come back. Other files of the same commit are still there: name them, as in `rdv checkout REV -- data/other.csv`.

### `bad-lock`

This comes up in a project with Git, after a merge in which you and a co-author both changed the same data file. Git could not decide whose version counts, and left both in `rdv.lock`. rdv prints the commands that take one side. Run one of them, then `rdv checkout --lock`. [Conflicts](/developers/git/#conflicts) has the details.

### `damaged-data`

The disk no longer holds what rdv wrote to it. rdv never gives you wrong data in place of it. Run `rdv verify` to see which versions are affected, and get the project folder from your backup.

## No error, but not what you expected

**A new file isn't noticed.** `rdv status` only speaks about files that you have added. Run `rdv add data` again after you put a new file there.

**`rdv diff` shows nearly every row.** The rows are probably in another order. `rdv diff --key firm,year` pairs them by the columns that identify a row. See [when it shows more than you expect](/guide/see-changes/#when-it-shows-more-than-you-expect).

**`git clean` deleted my data files.** With `-x`, Git deletes everything that it ignores, and that includes your data files. Their history is still there: `rdv checkout --force HEAD` brings back every file as you last committed it. Changes that you had not committed are lost.

**The time in `rdv log` is off by some hours.** It is universal time (UTC), so that it means the same everywhere.

**The terminal doesn't know `rdv`.** Open a new window. If that doesn't help, see [the terminal does not find rdv](/start/install/#the-terminal-does-not-find-rdv).

## Still stuck?

`rdv help diff` explains the command `diff`, and so on for each command. You can also [open an issue](https://github.com/mgao6767/rdv/issues). Please include what you typed and what rdv answered, but none of your data: issues are public.
