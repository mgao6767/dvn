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

You are now on the new branch `winsorised`. Nothing in your files changed. After you write the cleaned returns to `data/returns.csv`, save the result.

```sh
dvn add data/returns.csv
dvn commit -m "Winsorise returns at 1%"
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

`-d` checks that the branch's upstream contains all its versions. If the upstream is missing, dvn checks the current commit instead. If it has versions of its own, dvn says so, and `dvn branch -D` removes it all the same. Versions that no branch and no tag leads to stay while `dvn reflog` still lists them, 30 days or more, and `dvn gc` deletes them after that.

## Look at an old version without a branch

```sh
dvn checkout HEAD~3
```

This puts the files of that version in place and leaves you on no branch. This is called a detached `HEAD`. A commit here says `on no branch` and leaves `main` where it was.

To keep the work, run `dvn switch -c study` before you go back with `dvn switch main`. Already switched away? Find the last commit you want in `dvn reflog` and run `dvn branch study ID` with its ID. This gives the work a name and leaves your files alone.

For just one file, `dvn checkout HEAD~3 -- data/loans.dta` leaves you on your branch. A script can also [check the branch before it commits](/recipes/save-a-version-from-a-script/#advanced-branch-check).

## Follow a branch from a co-author

After `dvn fetch`, use `dvn switch topic` when only one remote has a branch called `topic`. This creates the local branch and sets its upstream. If several remotes have it, choose one with `dvn switch -c topic origin/topic`.

`dvn log --oneline 'HEAD..@{u}'` lists the commits on the upstream that you have yet to take. `dvn checkout -` returns to the previous branch.
