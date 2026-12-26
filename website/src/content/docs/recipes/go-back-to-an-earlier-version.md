---
title: Go back to last week's version of a dataset
description: Find an earlier saved version of a data file, look at it, and get it back as a new file or in place of the present one.
---

Last week's numbers were right and today's are not. You saved versions along the way, and you want the file as it was then.

1. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and list the versions of the file. The latest is at the top.

   ```sh
   dvn log -- data/loans.csv
   ```

   ```text title="dvn answers"
   commit ea87893b37a8  2026-12-25T03:07:17Z  0 added, 1 modified, 0 removed  on: HEAD, main
     data: 23e195d96a2d
       Drop loan 1007, add loan 1013 and loan-to-value
   commit dfbfb9ba2837  2026-12-25T03:07:16Z  0 added, 1 modified, 0 removed
     data: 925adef9f610
       Correct the rate of loan 1004
   commit ea682becd3ee  2026-12-25T03:07:16Z  1 added, 0 modified, 0 removed
     data: 0d52bf03cd52
       Data as received
   ```

   Each `commit` is one saved version, with its ID, the time in universal time (UTC) and your note. Pick the ID of the version you want. Here it starts with `dfbfb9ba`. Substitute your own ID below. `HEAD~1` counts back one commit in the whole project, even if it changed a different file.

2. Look into the earlier version to see whether it is the right one.

   ```sh
   dvn show dfbfb9ba:data/loans.csv --limit 3
   ```

   ```text title="dvn answers"
   dfbfb9ba:data/loans.csv  csv  13 lines, 5 columns, 328 bytes
     columns: loan, state, year, amount, rate
     line  loan  state  year  amount  rate
        2  1001  NY     2021  285000  6.82
        3  1002  TX     2021  322000  5.78
        4  1003  CA     2021  157000  6.37
     lines 2 to 4 of 13. Next: --rows 5:7
   ```

3. Write it to a new file beside the present one. This is the safe way: nothing you have is touched.

   ```sh
   dvn checkout dfbfb9ba --output data/loans-before.csv -- data/loans.csv
   ```

   ```text title="dvn answers"
   wrote 328 bytes to data/loans-before.csv
   ```

## Put it in the place of the present file

If you want to go on working from the earlier version:

```sh
dvn checkout dfbfb9ba -- data/loans.csv
```

```text title="dvn answers"
restored from dfbfb9ba2837: 1 file changed
  modified  data/loans.csv
```

The earlier file is now on disk and staged. Your branch stays where it was. Review `dvn diff --staged`, then save just this file as a new version.

```sh
dvn commit -m "Back to the version before loan-to-value" -- data/loans.csv
```

## If something goes wrong

**dvn says `destination-exists`.** There is already a file with the name after `--output`, and dvn does not write over it. Choose another name.

**dvn says `pending-changes`.** The present file has changes that you never saved. Keep a separate copy, or save this file with `dvn commit -m "Before restoring" -- data/loans.csv`. Retry with the ID you chose in step 1.

## Related

- [Undo the last saved version of your data](/recipes/undo-the-last-saved-version/)
- [List every saved version of a data file](/recipes/list-versions-of-a-data-file/)
- [Go back to an earlier version](/guide/go-back/)
