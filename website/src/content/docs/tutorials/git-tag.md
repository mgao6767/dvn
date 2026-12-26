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
dvn status --lock --exit-code
```

You should see `same: 1 file`. With `--exit-code` a mismatch also returns 1, so a script can stop before it runs an analysis on the wrong data. If dvn stops because your copy has unsaved changes, inspect them before doing anything else.

See [checking that data match the code](/recipes/check-data-matches-the-code/) for the same check in a working project.
