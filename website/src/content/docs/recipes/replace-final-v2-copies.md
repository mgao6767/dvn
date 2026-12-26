---
title: Replace files named final_v2 with one file and its history
description: Turn loans.csv, loans_v2.csv and loans_final.csv into one file with a history, so you always know which version is which.
---

Your folder holds `loans.csv`, `loans_v2.csv` and `loans_final.csv`, and you are no longer sure how they differ. You want one file, `data/loans.csv`, and the older states behind it.

1. Open a terminal [in the folder](/start/install/#go-to-your-folder) and find out what each copy changed. This reads the files and changes nothing. The older file comes first.

   ```sh
   dvn diff --no-index loans.csv loans_v2.csv --limit 0
   ```

   ```text title="dvn answers"
   modified  loans.csv -> loans_v2.csv  rows: 0 added, 0 removed, 1 changed (329 -> 328 bytes)
     changed in: rate (1)
     0 of 1 change shown. Next: --changes 1
   ```

   ```sh
   dvn diff --no-index loans_v2.csv loans_final.csv --limit 0
   ```

   ```text title="dvn answers"
   modified  loans_v2.csv -> loans_final.csv  rows: 1 added, 1 removed, 0 changed; columns: ltv added (328 -> 392 bytes)
     line 1 was taken as the column names; values in columns that came or went are not compared
     0 of 2 changes shown. Next: --changes 1:2
   ```

   Leave out `--limit 0` to see the rows.

2. Make a folder `data` and put a copy of the oldest file there, as `data/loans.csv`. Then start the history. `commit` is the word dvn uses for saving a version.

   ```sh
   dvn init
   dvn add data/loans.csv
   dvn commit -m "Data as received"
   ```

3. Copy the next file over `data/loans.csv`, so that it replaces it, and save a version. The file is now tracked, so you can commit it by name. The note says what step 1 told you.

   ```sh
   dvn commit -m "Correct the rate of loan 1004" -- data/loans.csv
   ```

4. Do the same with the last copy.

   ```sh
   dvn commit -m "Drop loan 1007, add loan 1013 and loan-to-value" -- data/loans.csv
   ```

5. Check that all of them are there.

   ```sh
   dvn log
   ```

   ```text title="dvn answers"
   commit 2e2774a9ee6c  2026-12-25T03:07:09Z  0 added, 1 modified, 0 removed  on: HEAD, main
     data: 23e195d96a2d
       Drop loan 1007, add loan 1013 and loan-to-value
   commit b30580198273  2026-12-25T03:07:09Z  0 added, 1 modified, 0 removed
     data: 925adef9f610
       Correct the rate of loan 1004
   commit a3a424b5a46e  2026-12-25T03:07:09Z  1 added, 0 modified, 0 removed
     data: 0d52bf03cd52
       Data as received
   ```

Each `commit` in this list is one saved version. When you have checked that you can [get an old one back](/recipes/go-back-to-an-earlier-version/), you can delete the copies with the old names.

From now on you change `data/loans.csv` and run `dvn commit -m "..." -- data/loans.csv` whenever you want to keep a version.

## Related

- [Keep versions of a CSV file without Git](/recipes/keep-versions-of-a-csv-file/)
- [Compare two CSV files](/recipes/compare-two-csv-files/)
- [List every saved version of a data file](/recipes/list-versions-of-a-data-file/)
