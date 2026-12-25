---
title: Check whether two data files are identical
description: Find out whether your copy of a dataset is exactly the same as a co-author's copy, and see the rows that differ if it is not.
---

A co-author sends you their copy of the data, and the results do not match. Before you look at the code, you want to know whether you both have the same file.

This needs no project. dvn only reads the two files.

1. Put their file next to yours under another name, and open a terminal [in that folder](/start/install/#go-to-your-folder).

2. Compare the two.

   ```sh
   dvn diff --no-index loans.csv loans_from_coauthor.csv
   ```

   ```text title="dvn answers"
   identical: loans.csv and loans_from_coauthor.csv
   ```

   `identical` means that the two files are the same, byte for byte.

3. If they differ, dvn counts how. Add `--limit 0` to get only the counts.

   ```sh
   dvn diff --no-index loans.csv loans_other.csv --limit 0
   ```

   ```text title="dvn answers"
   modified  loans.csv -> loans_other.csv  rows: 1 added, 1 removed, 0 changed; columns: ltv removed (392 -> 328 bytes)
     line 1 was taken as the column names; values in columns that came or went are not compared
     0 of 2 changes shown. Next: --changes 1:2
   ```

   Without `--limit 0` you see the rows.

This works for every kind of file. For CSV, Stata, SAS, SPSS, R, Parquet, Feather and Excel files, dvn also shows the rows that differ.

## If something goes wrong

**The files hold the same numbers, but dvn lists every row.** In a text file, `4.5` and `4.50` are different text. Add `--tolerance 0` to compare them as numbers. See [ignore rounding differences](/recipes/ignore-rounding-differences/).

## Related

- [Check that two files hold the same table, in any format or order](/recipes/check-two-files-hold-the-same-table/)
- [Send a co-author exactly the version a table was made from](/recipes/record-which-data-a-table-used/)
- [Check that a data file is the one the code was run with](/recipes/check-data-matches-the-code/), for projects with Git
- [Work with co-authors](/guide/coauthors/)
