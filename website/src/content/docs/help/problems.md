---
title: "When dvn says no: error messages and what to do"
description: The most common dvn error messages, such as pending-changes and not-a-repository, with what they mean and what to do next.
sidebar:
  label: When dvn says no
---

An error has a name in brackets, says what is wrong, and often lists commands that help. dvn stops before it changes anything that could be lost.

### `not-a-repository`

```text
error[not-a-repository]: this folder is in no repository of dvn
```

The terminal is in the wrong folder, or you haven't run `dvn init` in this one yet. [Go to your project folder](/start/install/#go-to-your-folder) and try again. If you only want to compare two files, you don't need a repository: use [`dvn diff --files`](/guide/compare-two-files/).

### `pending-changes`

A file has changes that you haven't saved, and the command would write over them. Save them with `dvn commit -m "..."`, and run the command again. [Go back](/guide/go-back/) explains the other way, `--force`, which destroys them.

### `file-not-found`

A file that belongs to the history is not on the disk any more. dvn offers both ways out:

- **You deleted it on purpose:** `dvn rm --cached -- data/loans.csv`. Its earlier versions stay in the history.
- **You want it back:** `dvn checkout --force HEAD -- data/loans.csv`.

### `unknown-revision`

There is no version with this name. `dvn log` lists the versions, and `dvn tag` the names you gave.

### `destination-exists`

You asked for a copy with `--output`, and there is already a file with that name. Choose another one.

### `file-changed-during-read`

Another program wrote to the file while dvn read it. Wait until your script has finished, or close the file in the other program, and try again.

### `behind-lock` or `not-held`

These come up in a project with Git, when a co-author changed the data and your computer doesn't have the new files. If you share a folder for the data, type `dvn fetch` and then `dvn checkout --lock`. Otherwise ask your co-author for a bundle and type `dvn import` with its name. [Work with co-authors](/guide/coauthors/) shows both ways, and [dvn and Git](/developers/git/#data-that-a-co-author-committed) has the details.

### `forgotten`

You asked for a version that someone took out of the history on purpose with `dvn forget`, because the data had to be destroyed. The history still knows that it existed, but the content is gone and can't come back. Other files of the same commit are still there: name them, as in `dvn checkout REV -- data/other.csv`.

### `bad-lock`

This comes up in a project with Git, after a merge in which you and a co-author both changed the same data file. Git could not decide whose version counts, and left both in `dvn.lock`. dvn prints the commands that take one side. Run one of them, then `dvn checkout --lock`. [Conflicts](/developers/git/#conflicts) has the details.

### `damaged-data`

The disk no longer holds what dvn wrote to it. dvn never gives you wrong data in place of it. Run `dvn verify` to see which versions are affected, and get the project folder from your backup.

## No error, but not what you expected

**A new file isn't noticed.** `dvn status` only speaks about files that you have added. Run `dvn add data` again after you put a new file there.

**`dvn diff` shows nearly every row.** The rows are probably in another order. `dvn diff --key firm,year` pairs them by the columns that identify a row. See [when it shows more than you expect](/guide/see-changes/#when-it-shows-more-than-you-expect).

**`git clean` deleted my data files.** With `-x`, Git deletes everything that it ignores, and that includes your data files. Their history is still there: `dvn checkout --force HEAD` brings back every file as you last committed it. Changes that you had not committed are lost.

**The time in `dvn log` is off by some hours.** It is universal time (UTC), so that it means the same everywhere.

**The terminal doesn't know `dvn`.** Open a new window. If that doesn't help, see [the terminal does not find dvn](/start/install/#the-terminal-does-not-find-dvn).

## Still stuck?

`dvn help diff` explains the command `diff`, and so on for each command. You can also [open an issue](https://github.com/mgao6767/dvn/issues). Please include what you typed and what dvn answered, but none of your data: issues are public.
