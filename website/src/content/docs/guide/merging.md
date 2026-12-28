---
title: Merge two branches of data
description: Bring the versions of one dvn branch into another, and settle a data file that both branches changed, without anything being written into the file.
sidebar:
  label: Merge two branches
---

You tried something on a branch, or a coauthor worked on one, and now both lines of versions should become one. `dvn merge` does that, with the words of Git.

:::note
In a project that uses `dvn git on`, Git merges the branches: `git merge` merges the code and `dvn.lock`, and the data follows. dvn then has no merge of its own.
:::

If one person moved a file and the other edited it, the edit follows the move when dvn can identify a single old and new name with identical bytes. A rename on one side and a deletion on the other need a decision.

## Merge a branch

First check `dvn status` and commit or put aside unfinished work. Run `dvn diff main winsorised` to see how the branches differ.

Go to the branch that should receive the versions, and name the other one:

```sh
dvn switch main
dvn merge winsorised
```

```text
merged a41f0c77d2b9 into main with the commit 0d93e1f5a2c8: 2 files changed
  modified  data/returns.csv
  added     data/limits.csv
```

dvn takes each file from the branch that changed it. A file that only `winsorised` changed is now as `winsorised` has it, and a file that only `main` changed stays. The new version has both lines before it, and `dvn log` shows that:

```text
commit 0d93e1f5a2c8  2026-03-05T10:02:44Z  1 added, 1 modified, 0 removed  on: HEAD, main
  merge of: 6c1d2a90b7e4 and a41f0c77d2b9
    Merge branch 'winsorised'
```

If `main` has no version of its own since the branch started, there is nothing to combine. dvn then only moves `main` forward to the version of the branch, and says so.

dvn compares whole files. It does not combine the rows of two versions of one file: that would be a guess about your data.

## When both branches changed the same file

Then dvn cannot know which version you want, and it does not guess:

```console
$ dvn merge winsorised
unmerged: 1 file that both sides changed. The merge of a41f0c77d2b9 into main is open
  both modified  data/returns.csv
  Each is here as this branch has it. The other side: dvn diff --theirs
  Make the file right, or take a side whole: dvn restore --theirs PATH
  Then: dvn add PATH, and dvn merge --continue. To go back: dvn merge --abort
```

Nothing was written into `data/returns.csv`. It is still exactly as `main` has it, and your statistics program opens it as before. This is where dvn differs from Git, which writes markers into a text file: in a data file they would be damage.

The file is now *unmerged*, and `dvn status` lists it until you have said what it should be.

**1. Look at the difference.**

```sh
dvn diff --theirs      # your file against the version of the other branch
dvn diff --base        # your file against the version both started from
```

**2. Choose one version.** To take the file from `winsorised`, run this command.

```sh
dvn restore --theirs data/returns.csv
```

To keep the file from `main`, leave it as it was when the merge stopped. If you have already edited it and want to start again from `main`, use `dvn restore --ours data/returns.csv`. You can also produce the right file yourself by running your script on the merged inputs.

**3. Say that it is settled, and end the merge.**

```sh
dvn add data/returns.csv
dvn merge --continue
```

`dvn add` has to name the file itself. `dvn add .` does not settle an unmerged file, because nothing in the file would show you that you forgot it.

If one branch removed the file and the other changed it, the choice is between keeping and removing: `dvn add PATH` keeps it, `dvn rm PATH` removes it.

## Change your mind

```sh
dvn merge --abort
```

The files that the merge changed are again as your last version has them, and the merge is over. Files that the merge did not touch stay as they are.

## Before you merge

- Save or put aside your own changes first. dvn stops, and changes nothing, if a file that the merge would replace has changes that are not saved, or if files are staged.
- `dvn merge --ff-only NAME` merges only if no file can be in question: it moves the branch forward or does nothing.
