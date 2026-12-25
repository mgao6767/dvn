---
title: Compare two files after a column was renamed
description: Compare two versions of a dataset in which a variable has a new name, so that it counts as one column and not as two.
---

In the new file, the variable `rate` is called `int_rate`. A comparison shows one column removed and one added, and you cannot see whether its values changed.

1. Compare the files as they are.

   ```sh
   dvn diff --no-index loans_old.csv loans_new.csv
   ```

   ```text title="dvn answers"
   modified  loans_old.csv -> loans_new.csv  rows: 0 added, 0 removed, 0 changed; columns: int_rate added; rate removed (328 -> 332 bytes)
     line 1 was taken as the column names; values in columns that came or went are not compared
     all other values are unchanged
     to compare them as one column: --rename rate int_rate
              !                               ---   +++
     #  line  @@   loan  state  year  amount  rate  int_rate
   ```

   dvn does not guess that the two columns are one. Since exactly one column went and one came, it prints the option that pairs them.

2. Give both names, the old one first.

   ```sh
   dvn diff --no-index loans_old.csv loans_new.csv --rename rate int_rate
   ```

   ```text title="dvn answers"
   modified  loans_old.csv -> loans_new.csv  rows: 0 added, 0 removed, 1 changed; 12 rows, 5 columns (328 -> 332 bytes)
     changed in: int_rate (1)
     compared under two names: rate->int_rate
     line 1 was taken as the column names
     #  line  @@   loan  state  year  amount  rate->int_rate
     1     9  ->   1008  IL     2022  243000  3.82->5.25
   ```

   The column is headed `rate->int_rate`, and one value in it changed.

For more than one renamed column, repeat the option: `--rename rate int_rate --rename amount principal`.

The same option works inside a project, as in `dvn diff --rename rate int_rate`.

## Related

- [Compare two datasets that are sorted differently](/recipes/compare-files-sorted-differently/)
- [Find the rows where one variable changed](/recipes/find-changes-in-one-column/)
