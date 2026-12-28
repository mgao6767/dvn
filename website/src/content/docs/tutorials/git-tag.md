---
title: Recover the data behind a Git tag
description: Find out why the count in a report changed. Use a Git tag to read the old report and recover its CSV alongside the new one.
sidebar:
  label: 2. Recover a submission
next:
  link: /tutorials/
  label: Choose another tutorial
---

The data provider sends a revision. Your submitted report says there were three loans from 2022. Does the sentence still hold?

Continue in `loan-report` from [the first lesson](/tutorials/git-lock/). You need the Git tag `submitted` and the data saved by dvn.

## Check the new delivery against the submission

Download <a href="/samples/loans-corrected.csv" download>loans-corrected.csv</a>. In the practice folder, replace `loans.csv` with this file, keeping the name **`loans.csv`**.

```sh
dvn status --lock
dvn diff --key loan git:submitted
```

The first command should say `different: 1 of 1 file`. The second reads `dvn.lock` at the Git tag and compares its data with your file on disk.

Both files have eight loans. Which change affects your sentence?

<details>
<summary>Check the count for 2022</summary>

Loan 1006 from 2022 left. Loan 1009 from 2023 took its place. The rate on loan 1004 also changed, but that has no effect on the count. Only 1004 and 1005 are from 2022 now.

</details>

## Save the revision

Change `report.md` to read `Two loans in 2022.` Save it. Record the revised data, then inspect what you are about to give Git.

```sh
dvn add loans.csv
dvn commit -m "Use the revised delivery"
git add report.md dvn.lock
git diff --cached --name-only
```

`dvn add` can say `tracking no new files` because it already knows this path. The staged Git changes should be `dvn.lock` and `report.md`.

```sh
git commit -m "Revise the count for 2022"
dvn status --lock
```

You should see `same: 1 file` again. You can now reproduce either count.

## Follow a single loan

Which delivery changed the rate for loan 1004?

```sh
dvn log --key loan=1004 --columns rate -- loans.csv
```

Look under `Use the revised delivery` for this line.

```text
loans.csv  loan=1004  rate: 49.8 -> 4.98
```

Try `loan=1006` instead. That loan disappeared. The history distinguishes a row leaving the table from a rate changing in place.

## Answer a question about the old report

A reviewer asks for the data behind your first count. Stay on `main`.

```sh
git show submitted:report.md
dvn checkout git:submitted --output submitted.csv -- loans.csv
```

Git prints `Three loans in 2022.` The second command writes the file that went with that sentence to `submitted.csv`. Your current `loans.csv` is still the revision.

```sh
dvn diff --no-index submitted.csv loans.csv --key loan
```

Find loan 1006 again. Its presence in `submitted.csv` explains the extra loan in the report you sent.

The new copy, `submitted.csv`, has a different name. The ignore rule for `loans.csv` does not cover it. Keep it out of Git by staging files by name.

## Would a clean Git checkout prove the data match?

Imagine a colleague copied the old file over `loans.csv` by mistake. You can rehearse this in the practice folder because both versions are already saved.

Close any program using the files. Copy `submitted.csv` over `loans.csv`, keeping both names. Then ask Git and dvn about the file.

```sh
git status --short -- loans.csv
dvn status --lock
```

<details>
<summary>Why do the two checks disagree?</summary>

Git has no tracked change to report for `loans.csv`. Its copy of `dvn.lock` is unchanged too. The lock still identifies the revised delivery. The file on disk now belongs to the submission, so dvn reports `different: 1 of 1 file`.

</details>

Here dvn recognises the submitted file as a version it already has. Bring back the file the current Git commit calls for and check again.

```sh
dvn checkout --lock
dvn status --exit-code git:HEAD
```

You should see `same: 1 file`. With `--exit-code` a mismatch also returns 1, so a script can stop before it runs an analysis on the wrong data. If dvn stops because your copy has unsaved changes, inspect them before doing anything else.

## Try it in a fresh clone

Your reviewer has the Git tag but none of your local data history. You can play both parts on one computer. Start on `main` in `loan-report`. Choose unused names for the two folders you will create beside it, here `loan-data.dvn` and `review`.

As the author, send `main` to a local data repository. The first delivery is an ancestor of the revision, so one push shares both. This exercise stays on your computer.

```sh
dvn init --bare ../loan-data.dvn
dvn remote add origin ../loan-data.dvn
dvn log --oneline
dvn push
```

Now make the reviewer's copy and check out the submission. Look in the folder. `report.md` and `dvn.lock` are there. `loans.csv` is missing.

```sh
git clone . ../review
cd ../review
git switch --detach submitted
dvn status --exit-code git:HEAD
```

The check should fail with exit 1. Connect the reviewer's copy to the data repository and try again.

```sh
dvn git on
dvn remote add origin ../loan-data.dvn
dvn fetch
dvn checkout --lock
dvn status --exit-code git:HEAD
```

You should see `same: 1 file`. Open `loans.csv` and find loan 1006. The newer delivery is on the same drive, but the tag selected the one with three loans in 2022.

## Review the correction as a co-author

Stay at `submitted`. The data remote's `main` has advanced. Read the correction without changing the submitted file.

```sh
dvn log HEAD..origin/main --key loan=1004 --columns rate -- loans.csv
dvn diff HEAD...origin/main -- loans.csv
```

Find the original commit message and the change from `49.8` to `4.98`. The diff shows the other changes in the same delivery. Open `loans.csv` again. It still has the old rate. Now switch to the revised report.

```sh
git switch main
dvn status --exit-code git:HEAD
dvn log --key loan=1006 -- loans.csv
```

The earlier fetch brought both versions, so the switch can restore the revision offline. From here, `dvn log git:submitted..git:main` lists the data commits since the submission without switching back. The log shows when loan 1006 left the table. Which loan took its place?

See [working with co-authors](/guide/coauthors/#share-the-history-of-a-git-branch) to do this across machines.
