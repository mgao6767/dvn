---
title: Choose which changes go into a version
description: Stage the data files that are ready with dvn add, see what the next version will hold, and leave unfinished changes for a later one.
sidebar:
  label: Choose what to save
---

Two files have changed. The loans are ready and you are still working on the survey. Choose the loans with `dvn add`, then save what you chose with `dvn commit`. Choosing what goes into the next version is called staging.

:::note
In a project that uses `dvn git on`, Git has the staging area of the project. `dvn add` then only tracks files, and `dvn commit -m "..."` saves every tracked file as it is now.
:::

## See where you are

```sh
dvn status
```

```text title="dvn answers"
on main
not staged: 2 files
  modified  data/loans.csv
  modified  data/survey.csv
  To commit them: dvn add PATH and then dvn commit, or dvn commit -a
untracked: 1
  scratch/
```

`not staged` lists the tracked files that changed and are not chosen yet. `untracked` lists files and folders that dvn keeps no versions of.

## Stage a file

```sh
dvn add data/loans.csv
```

```text title="dvn answers"
staged 1 file; 121 bytes stored
  modified  data/loans.csv
```

dvn has stored the file as it is now. `dvn status` shows the two groups:

```text title="dvn answers"
on main
staged: 1 file
  modified  data/loans.csv
not staged: 1 file
  modified  data/survey.csv
  The next commit takes what is staged. To stage these too: dvn add PATH
untracked: 1
  scratch/
```

If you change `data/loans.csv` again after this, the next version still takes it as it was when you staged it. Run `dvn add` once more to take the newer state.

| Command | What it stages |
|---|---|
| `dvn add FILE` | One file |
| `dvn add FOLDER` | Every file in the folder that is new or has changed, and the removal of those that are gone |
| `dvn add -u` | Changes and removals of tracked files. New files stay out |
| `dvn add -A` | Every file, and the removal of tracked files that are gone |

## See what the next version will hold

```sh
dvn diff --staged        # what is staged, compared with the last version
dvn diff                 # what changed and is not staged yet
dvn diff HEAD            # both together: your files now, with the last version
```

The text after `#` is a remark. You don't have to type it.

## Take a file out again

Skip this step if you want to commit the loans.

```sh
dvn restore --staged data/loans.csv
```

The file on your disk stays as it is. It only moves back to `not staged`. `dvn reset` does this for all staged files at once.

Without `--staged`, `dvn restore data/loans.csv` does something else: it changes the file on your disk back to what was staged, or to the last version if nothing was. Changes that you never saved are then lost.

## Save the version

If you took the loans out in the previous step, run `dvn add data/loans.csv` again. Check `dvn diff --staged` before you commit.

```sh
dvn commit -m "Correct the rate of loan 1004"
```

The version holds what was staged. `data/survey.csv` keeps its changes, and they wait for a later version.

| Command | What the version takes |
|---|---|
| `dvn commit -m "..."` | What is staged |
| `dvn commit -a -m "..."` | Every tracked file as it is now. Tracked files that are gone are left out |
| `dvn commit -m "..." -- FILE` | This file as it is now, and nothing else |

If nothing is staged, `dvn commit -m "..."` checks the tracked files. If one has changed, it stops with `nothing-staged`. Stage the files you want with `dvn add`, or use `dvn commit -a -m "..."` to take every tracked change.

## A file under a new name

Suppose you save `gvkey.dta` for the first time. As in Git, `-a` stages changes and removals of tracked files. It leaves out the new file. If there is nothing else to save, dvn warns about the files it left out. Look for `??` in `dvn status -s`.

```sh
dvn add gvkey.dta
dvn commit -m "Unique firms"
```

You can leave both commands [in a script](/recipes/save-a-version-from-a-script/). Each `add` stages the current file, and `commit` records everything staged. To [save just one file](/recipes/save-a-version-from-a-script/#save-just-one-file), use `dvn commit -m "Update firms" -- gvkey.dta`.

## Files that dvn should leave alone

A project folder also holds files that need no versions, such as logs and scratch files. Name them in a file `.dvnignore` in the project folder, written like a `.gitignore`:

```text title=".dvnignore"
scratch/
*.log
```

`dvn status` no longer lists them as untracked, and `dvn add data` or `dvn add .` passes over them. `dvn add -f FILE` adds such a file all the same. `.dvnignore` itself is listed as untracked until you add it.
