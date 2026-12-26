---
title: List every saved version of a data file
description: See the history of a dataset, when each version was saved and with which note, and what each version changed.
---

You want to know what happened to `data/loans.csv` over time: which versions exist, when you saved them, and what each one changed.

1. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and list the versions that changed this file. The latest is at the top.

   ```sh
   dvn log -- data/loans.csv
   ```

   ```text title="dvn answers"
   commit 9d677bb9aa13  2026-12-25T03:07:18Z  0 added, 1 modified, 0 removed  on: HEAD, main
     data: a8f8db9ddcf8
       Drop loan 1007, add loan 1013 and loan-to-value
   commit 1211d2b9e86c  2026-12-25T03:07:18Z  0 added, 1 modified, 0 removed
     data: 1325d05c68d3
       Correct the rate of loan 1004
   commit a347a75dfb2a  2026-12-25T03:07:18Z  1 added, 0 modified, 0 removed
     data: 0d52bf03cd52
       Data as received
   ```

   Each `commit` is one saved version. The line shows its ID, the time in universal time (UTC), and how many files it added, changed or removed. Below it is your note.

2. Leave out the file name to list the versions of all files. By default dvn lists up to 20 commits from the current line of history. `-n` sets another number.

   ```sh
   dvn log -n 1
   ```

   ```text title="dvn answers"
   commit 9d677bb9aa13  2026-12-25T03:07:18Z  0 added, 1 modified, 0 removed  on: HEAD, main
     data: a8f8db9ddcf8
       Drop loan 1007, add loan 1013 and loan-to-value
   1 of 4 commits listed. All of them: -n 4
   ```

3. Compare the two latest entries from step 1, older first. Replace these IDs with yours. `HEAD~1` goes back one project commit, which may have changed a different file.

   ```sh
   dvn diff 1211d2b9 9d677bb9 -- data/loans.csv
   ```

   ```text title="dvn answers"
   modified  data/loans.csv  rows: 1 added, 1 removed, 0 changed; columns: ltv added (328 -> 392 bytes)
     line 1 was taken as the column names; values in columns that came or went are not compared
              !                                      +++
     #  line  @@   loan  state  year  amount  rate   ltv
     1     8  ---  1007  FL     2022  342000  4.96
     2    13  +++  1013  OH     2023  150000  6.90  0.90
   ```

4. Look into an earlier version. Name it by the first 8 characters of its ID, then a colon and the file.

   ```sh
   dvn show 1211d2b9:data/loans.csv --limit 4
   ```

   ```text title="dvn answers"
   1211d2b9:data/loans.csv  csv  13 lines, 5 columns, 328 bytes
     columns: loan, state, year, amount, rate
     line  loan  state  year  amount  rate
        2  1001  NY     2021  285000  6.82
        3  1002  TX     2021  322000  5.78
        4  1003  CA     2021  157000  6.37
        5  1004  NJ     2021  168000  4.98
     lines 2 to 5 of 13. Next: --rows 6:9
   ```

The line `data:` is an ID of the content of all files in that version. Two versions with the same data ID hold the same data. [Send a co-author exactly the version a table was made from](/recipes/record-which-data-a-table-used/) shows what it is good for.

## Related

- [Go back to last week's version of a dataset](/recipes/go-back-to-an-earlier-version/)
- [Name the data version before you submit a paper](/recipes/name-a-version-before-submitting/)
- [All commands](/help/commands/#how-to-name-a-version)
