---
title: See which rows and columns changed in a CSV file
description: List the rows that were added, removed or changed in a CSV file since its last saved version, with the old and the new value.
---

You saved a version of `data/loans.csv` some time ago. Now the file is different, and you want to know exactly how. If you have no saved version and only two files, see [compare two CSV files](/recipes/compare-two-csv-files/).

1. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and ask for the summary first. In a large file this is the safe start.

   ```sh
   dvn diff HEAD --limit 0 -- data/loans.csv
   ```

   ```text title="dvn answers"
   modified  data/loans.csv  rows: 1 added, 1 removed, 1 changed; columns: ltv added (329 -> 392 bytes)
     changed in: rate (1)
     line 1 was taken as the column names; values in columns that came or went are not compared
     0 of 3 changes shown. Next: --changes 1:3
   ```

   One row is new, one is gone, one changed in the column `rate`, and the column `ltv` is new. These counts are exact, whatever the size of the file.

2. List the changes.

   ```sh
   dvn diff HEAD -- data/loans.csv
   ```

   ```text title="dvn answers"
   modified  data/loans.csv  rows: 1 added, 1 removed, 1 changed; columns: ltv added (329 -> 392 bytes)
     changed in: rate (1)
     line 1 was taken as the column names; values in columns that came or went are not compared
              !                                             +++
     #  line  @@   loan  state  year  amount  rate          ltv
     1     5  ->   1004  NJ     2021  168000  49.80->4.98  0.80
     2     8  ---  1007  FL     2022  342000  4.96
     3    13  +++  1013  OH     2023  150000  6.90         0.90
   ```

3. Look at one change with every column on a line of its own. The number is the one in the column `#`.

   ```sh
   dvn diff HEAD --changes 2 --full -- data/loans.csv
   ```

   ```text title="Part of what dvn answers"
     change 2: line 8 removed
       loan: 1007
       state: FL
       year: 2022
       amount: 342000
       rate: 4.96
     change 2 of 3. Next: --changes 3
   ```

## How to read it

| Mark | Meaning |
|---|---|
| `->` | The row changed. The changed value is written `old->new` |
| `+++` | The row is new. Above a column name, the column is new |
| `---` | The row was removed. Above a column name, the column was removed |
| `line` | The line of the row in the file. Line 1 holds the column names |

dvn compares with the last saved version and changes nothing. To save just this file, run `dvn commit -m "Update loans" -- data/loans.csv`. `commit` is the word dvn uses for saving a version.

## Related

- [Find which rows a cleaning script dropped](/recipes/find-rows-a-script-dropped/)
- [Find the rows where one variable changed](/recipes/find-changes-in-one-column/)
- [See what changed](/guide/see-changes/), with all options
