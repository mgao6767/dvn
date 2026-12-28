---
title: Tie a report to its data
description: Commit a report and dvn.lock with Git. Check which files Git will store and tag the submission so you can reproduce it later.
sidebar:
  label: 1. Tie a report to its data
prev:
  link: /tutorials/
  label: Choose a tutorial
---

You are about to submit a report. You already use Git for the text. You also want to be able to answer “Which copy of `loans.csv` did I use?” six months from now.

## Start a small Git project

Use a computer set up to make Git commits. [Install dvn](/start/install/) and make an empty folder called `loan-report` outside any other repository. [Open a terminal there](/start/install/#go-to-your-folder).

```sh
git init -b main
dvn git on
```

`dvn git on` sets up dvn in this folder and installs Git hooks in this copy of the project. The file that connects the two histories is `dvn.lock`.

Download <a href="/samples/loans.csv" download>loans.csv</a> into the folder. Find loans 1004, 1005 and 1006. All three are from 2022. Save a plain text file called `report.md` beside the CSV with this one line.

```text title="report.md"
Three loans in 2022.
```

## Save the data first

```sh
dvn add loans.csv
dvn commit -m "Loans as received"
```

With Git integration on, `dvn add` tells dvn which files to track and adds them to `.gitignore`. `dvn commit` takes the current contents of **all tracked data files** and updates the lock. Git handles staging for the report and the lock.

## Look inside the next Git commit

```sh
git add .gitattributes .gitignore dvn.lock report.md
git diff --cached --name-only
```

```text title="Git answers"
.gitattributes
.gitignore
dvn.lock
report.md
```

Check that `dvn.lock` is there and `loans.csv` is absent. If you see the CSV, stop and check what you staged before committing. Anyone who can read the lock can see the data file names, sizes and IDs.

## Tag the submission

```sh
git commit -m "Report the number of loans in 2022"
git tag submitted
dvn status --lock
```

Look for `same: 1 file`. The data on disk match the lock in the report you just committed. `submitted` is a Git tag. It names the report and, through the lock, the data you used.

## What would a co-author get?

Predict which of the following commands will print anything. Then try them.

```sh
git ls-files -- loans.csv
git show submitted:dvn.lock
```

The first should be silent. The second shows the lock recorded at submission. Find `loans.csv` there. The `# dvn commit` line identifies the data commit that goes with this report. A co-author who clones your Git project can check a file they already have against that lock, even if they have no dvn history.

To recover a missing file they also need [access to the data](/recipes/track-data-alongside-a-git-repository/). This is worth checking before sending a replication package.

Next, [replace the data and recover the submitted version](/tutorials/git-tag/) without switching branches.
