---
title: Compare two CSV files and list the differences
description: Compare two CSV files row by row and column by column from the command line. No project, no Git and no spreadsheet needed.
---

You have two files, `loans_january.csv` and `loans_march.csv`, and want to know how they differ. Opening both in a spreadsheet and looking for differences by eye does not work with thousands of rows.

This needs no project and no `dvn init`. dvn only reads the two files.

1. Open a terminal [in the folder with the files](/start/install/#go-to-your-folder).

2. Compare them. The older file comes first.

   ```sh
   dvn diff --no-index loans_january.csv loans_march.csv
   ```

   ```text title="dvn answers"
   modified  loans_january.csv -> loans_march.csv  rows: 1 added, 1 removed, 1 changed; columns: ltv added (329 -> 392 bytes)
     changed in: rate (1)
     line 1 was taken as the column names; values in columns that came or went are not compared
              !                                             +++
     #  line  @@   loan  state  year  amount  rate          ltv
     1     5  ->   1004  NJ     2021  168000  49.80->4.98  0.80
     2     8  ---  1007  FL     2022  342000  4.96
     3    13  +++  1013  OH     2023  150000  6.90         0.90
   ```

   The first line counts the differences: one row added, one removed, one changed, and a new column `ltv`. Below, `->` marks a changed row with the old and the new value, `---` a row that only the first file has, and `+++` a row that only the second file has.

3. For large files, ask for the counts only.

   ```sh
   dvn diff --no-index loans_january.csv loans_march.csv --limit 0
   ```

   ```text title="dvn answers"
   modified  loans_january.csv -> loans_march.csv  rows: 1 added, 1 removed, 1 changed; columns: ltv added (329 -> 392 bytes)
     changed in: rate (1)
     line 1 was taken as the column names; values in columns that came or went are not compared
     0 of 3 changes shown. Next: --changes 1:3
   ```

Files with tabs, semicolons or bars between the values work in the same way, whatever the ending of the file name.

## If something goes wrong

**dvn says `rows are not compared`.** The two files are of different kinds, such as a CSV file and an Excel workbook. Save both in the same format first.

**Nearly every row is listed.** The files are sorted differently, or the numbers are written in another way. See [files that are sorted differently](/recipes/compare-files-sorted-differently/) and [rounding differences](/recipes/ignore-rounding-differences/).

## Related

- [Check whether two data files are identical](/recipes/check-two-files-are-identical/)
- [See what changed between two Excel files](/recipes/compare-two-excel-files/)
- [Compare any two files](/guide/compare-two-files/), with the table of formats
