---
title: Check that a data file is the one the code was run with
description: You cloned a Git project and received the data separately. One command says whether each data file is exactly the one the code expects.
---

You cloned a co-author's Git project and received the data separately, perhaps on a shared drive. Before running the code, check that you have the files your co-author used.

The project must hold a file `dvn.lock`, which the author made with [dvn and Git](/recipes/track-data-alongside-a-git-repository/). You need no `dvn init`.

1. Put the data files where the project expects them, here in `data`.

2. Open a terminal in the folder of the project and ask.

   ```sh
   dvn status --lock --exact
   ```

   ```text title="dvn answers"
   same: 2 files
     data of the lock: a03314ce03731185f141d38d180ae4ee072c2c4be665d8b030403538c20c2f02
   ```

   `same` means that every file matches the lock byte for byte. Compare the full ID on the second line with the one cited in the paper. The ID describes the lock even when a file differs, so check both lines.

   In 0.6.1 and earlier, `--exact` makes dvn read the files even inside a repository where the size and modification time look unchanged.

## Check before running a script

Use `--exit-code` to run the analysis only when the files match.

```sh
dvn status --lock --exact --exit-code && python analysis.py
```

The check exits with 0 for a match and 1 for a difference. An error also stops the line before Python runs.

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

Ask the author for the right file. In a project with Git, dvn does not send the data: the author shares the files in another way.

A file that differs only in how it was saved can say so, if the author let the lock keep table IDs with `dvn git on --table-ids`:

```text title="dvn answers"
different: 1 of 2 files
  data of the lock: 410ab66c1a99317904a1a22cd2c0611141c3e40b795933ed7542c1c78581d152
  different  data/loans.dta  (the same table: other bytes, the same columns and values)
```

The file is not the author's file byte for byte, but it holds the same columns with the same values. This happens when a program saved the file again or sorted it. See [check that two files hold the same table](/recipes/check-two-files-hold-the-same-table/).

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
