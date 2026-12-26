---
title: Try something on a branch
description: Keep two lines of versions of your data side by side with dvn branches, switch between them, and go back to the main line at any time.
sidebar:
  label: Try something on a branch
---

A branch is a line of versions with a name. Your project starts on the branch `main`. When you want to try something without disturbing that line, such as another way to clean the data, start a second branch. Both keep their own versions, and you move between them with one command. This works as in Git, with the same words.

:::note
In a project that uses `dvn git on`, the branches of Git do this job: `git switch` moves the code, and the data follows. dvn then has no branches of its own.
:::

## Start a branch

```sh
dvn switch -c winsorised
```

You are now on the new branch `winsorised`. Nothing in your files changed. Work as usual and save versions:

```sh
dvn commit -a -m "Winsorise returns at 1%"
```

The version belongs to `winsorised`. The branch `main` is where you left it.

## Go back and forth

```sh
dvn switch main
```

dvn puts the files of `main` in place. `dvn switch winsorised` brings the others back. Only the files that differ between the two are rewritten.

If one of those files has changes that you have not saved, dvn stops and changes nothing, so that the changes are not lost:

```console
$ dvn switch main
error[pending-changes]: data/returns.csv has changes that are not committed
  keep them:    dvn commit -a -m "..."
  destroy them: dvn restore -- data/returns.csv
```

## See where you are

```sh
dvn branch
```

```text
* main        6c1d2a90b7e4  2026-03-02T09:14:07Z  Add the 2025 wave
  winsorised  a41f0c77d2b9  2026-03-04T16:40:31Z  Winsorise returns at 1%
```

The star marks the branch you are on. To see what one branch has that the other does not:

```sh
dvn log main..winsorised
dvn diff main winsorised
```

## Bring a branch back into the main line

```sh
dvn switch main
dvn merge winsorised
```

`main` now has the versions of both. [Merge two branches](/guide/merging/) says what happens if both changed the same file.

## Tidy up

```sh
dvn branch -m winsorised robustness     # another name
dvn branch -d robustness                # remove the name
```

`-d` removes a branch only if the branch you are on already leads to all its versions. If it has versions of its own, dvn says so, and `dvn branch -D` removes it all the same. Versions that no branch and no tag leads to stay while `dvn reflog` still lists them, 30 days or more, and `dvn gc` deletes them after that.

## Look at an old version without a branch

```sh
dvn checkout HEAD~3
```

This puts the files of that version in place and leaves the branches. dvn says that you are on no branch. `dvn switch main` takes you back. If you save versions there and want to keep them, give them a branch first: `dvn switch -c NAME`.
