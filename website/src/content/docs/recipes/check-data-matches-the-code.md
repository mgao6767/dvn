---
title: Check that a data file is the one the code was run with
description: You cloned a Git project and received the data separately. One command says whether each data file is exactly the one the code expects.
---

You cloned a co-author's Git project, or you replicate a paper. The data came on another way, such as a shared drive. Before you run anything, you want to know whether these are the files that the code was run with.

The project must hold a file `dvn.lock`, which the author made with [dvn and Git](/recipes/track-data-alongside-a-git-repository/). You need no `dvn init`.

1. Put the data files where the project expects them, here in `data`.

2. Open a terminal in the folder of the project and ask.

   ```sh
   dvn status --lock
   ```

   ```text title="dvn answers"
   same: 2 files
     data of the lock: a03314ce03731185f141d38d180ae4ee072c2c4be665d8b030403538c20c2f02
   ```

   `same` means that every file is exactly the one that belongs to this code. The second line is the data ID. If the paper cites a data ID, it is this one.

## What else it can say

A file that is another version shows as `different`:

```text title="dvn answers"
different: 1 of 2 files
  data of the lock: a03314ce03731185f141d38d180ae4ee072c2c4be665d8b030403538c20c2f02
  different  data/loans.csv
```

A file that is not there shows as `missing`:

```text title="dvn answers"
different: 2 of 2 files
  data of the lock: a03314ce03731185f141d38d180ae4ee072c2c4be665d8b030403538c20c2f02
  missing  data/loans.csv
  missing  data/survey.csv
```

If the author shared a [data remote](/guide/coauthors/#share-the-history-of-a-git-branch), connect it once and run `dvn fetch` followed by `dvn checkout --lock`. Otherwise ask for the right file.

A file that differs only in how it was saved can say so, if the author let the lock keep table IDs with `dvn git on --table-ids`:

```text title="dvn answers"
different: 1 of 2 files
  data of the lock: 410ab66c1a99317904a1a22cd2c0611141c3e40b795933ed7542c1c78581d152
  different  data/loans.dta  (the same table: other bytes, the same columns and values)
```

The file is not the author's file byte for byte, but it holds the same columns with the same values. This happens when a program saved the file again or sorted it. See [check that two files hold the same table](/recipes/check-two-files-hold-the-same-table/).

## Check a specific Git commit

```sh
dvn status --exit-code git:HEAD
```

This reads the lock from the current Git commit, even if someone edited the working lock. Replace `git:HEAD` with a tag such as `git:v1-submitted` to check a submission. Exit 0 means every named input matched. Exit 1 means a difference or a missing file. A higher code means the check could not be completed.

## If you go on working in the project

Run this once:

```sh
dvn git on
```

```text title="Part of what dvn answers"
taking over 2 files that dvn.lock names
on: Git commits say which data they belong to
```

A commit is a saved version, of the code in Git and of the data in dvn. dvn starts a history on your computer and takes in every file that is exactly what `dvn.lock` names. From then on your data follows the code when you switch branches in Git, as far as your computer has seen the versions.

## Related

- [Track data files alongside a Git repository](/recipes/track-data-alongside-a-git-repository/)
- [Check whether two data files are identical](/recipes/check-two-files-are-identical/), without Git
- [Work with co-authors](/guide/coauthors/)
