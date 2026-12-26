---
title: Send a co-author exactly the version a table was made from
description: Note the data ID when you make a table, get that exact version of the data back later, and let a co-author check that they hold the same.
---

A table in your draft was made three weeks ago, and the data has changed since. Your co-author wants the data that gives exactly this table.

Every saved version has a data ID. When both of you use `dvn init`, the same files under the same paths give the same data ID. Your commit messages and dates can differ.

## When you make the table

Before running the analysis, save the inputs it will read. Here the only input is `data/loans.csv`. For more files, repeat `dvn add` for each one. Review what is staged before you commit.

```sh
dvn add data/loans.csv
dvn diff --staged
dvn commit -m "Correct the rate of loan 1004"
dvn log -n 1
```

```text title="log answers"
commit 09d6e1a19424  2026-12-25T03:07:20Z  0 added, 1 modified, 0 removed  on: HEAD, main
  data: 925adef9f610
    Correct the rate of loan 1004
1 of 2 commits listed. All of them: -n 2
```

The ID after `data:` is short enough to use in commands. For a paper, run `dvn log -n 1 --json` and copy the full 64 characters of `data` into the notes of the table or the log of your analysis.

If an older entry says `fixed profile, content forgotten`, compare its ID only with [another fixed ID](/developers/interface/#comparing-ids). A citation can identify a version even after its contents have been removed. It cannot bring that version back.

## When your co-author asks

1. The data has moved on, but the version is still in the history.

   ```sh
   dvn log
   ```

   ```text title="dvn answers"
   commit 84c9531865d8  2026-12-25T03:07:20Z  0 added, 1 modified, 0 removed  on: HEAD, main
     data: 23e195d96a2d
       Drop loan 1007, add loan 1013 and loan-to-value
   commit 09d6e1a19424  2026-12-25T03:07:20Z  0 added, 1 modified, 0 removed
     data: 925adef9f610
       Correct the rate of loan 1004
   commit 96f26a47f467  2026-12-25T03:07:20Z  1 added, 0 modified, 0 removed
     data: 0d52bf03cd52
       Data as received
   ```

2. Write the files of that version into a new folder. Use `data:` and the first 8 characters of the ID.

   ```sh
   dvn checkout data:925adef9 --into for-coauthor
   ```

   ```text title="dvn answers"
   wrote 1 file, 328 bytes to for-coauthor
   ```

3. Send the folder in the way you usually share files.

## How your co-author checks it

Your co-author puts the files in the same folders as you have them, here `data/loans.csv`, and runs in the folder above:

```sh
dvn init
dvn add data
dvn commit -m "Data from my co-author"
dvn log
```

```text title="dvn answers"
commit 45c2c37f0352  2026-12-25T03:07:20Z  1 added, 0 modified, 0 removed  on: HEAD, main
  data: 925adef9f610
    Data from my co-author
```

The short ID after `data:` matches yours. Compare the full `data` values from `dvn log -n 1 --json` to check every saved path and byte. This covers just the files in the commit. A file left untracked does not enter the ID.

**If the IDs differ**, first check the paths. A commit with `loans.csv` at the top of the folder has a different ID from one with `data/loans.csv`. An extra file in either commit changes the ID too.

If either of you chose `dvn init --profile fixed`, check `dvn --version`. In 0.6.1 and earlier, both of you need the same profile for this check. The development version gives both profiles the same IDs for files you still hold. You can look up an older citation in the original repository with `dvn checkout data:ID --into for-coauthor`. Replace `ID` with the value you recorded.

For two single files, a direct comparison is quicker. See [check whether two data files are identical](/recipes/check-two-files-are-identical/).

## Related

- [Check that a data file is the one the code was run with](/recipes/check-data-matches-the-code/), which does this check in one command for projects with Git
- [Put the data of a paper into a folder for a replication package](/recipes/replication-package-folder/)
- [Data behind a paper](/guide/papers/)
