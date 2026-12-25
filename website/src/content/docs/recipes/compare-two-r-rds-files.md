---
title: Compare two R data frames saved as .rds files
description: List the rows and columns that differ between two .rds files written by saveRDS, without starting R or loading the data.
---

You saved a data frame with `saveRDS` last month and again today, as `firms_v1.rds` and `firms_v2.rds`. You want to know which rows and values differ.

This needs no project and no R. dvn only reads the two files.

1. Open a terminal [in the folder with the files](/start/install/#go-to-your-folder) and compare. The older file comes first.

   ```sh
   dvn diff --no-index firms_v1.rds firms_v2.rds
   ```

   ```text title="dvn answers"
   modified  firms_v1.rds -> firms_v2.rds  rows: 1 added, 1 removed, 1 changed; 6 rows, 4 columns (410 -> 408 bytes)
     changed in: sales (1)
     #  row  @@   firm   year  sales     employees
     1    2  ---  Birch  2022  8.1              95
     2    4  ->   Elm    2023  7.7->8.7         90
     3    6  +++  Gum    2023  5.2              61
   ```

   The row of Birch is gone, the sales of Elm went from 7.7 to 8.7, and Gum is new.

2. To look into a file:

   ```sh
   dvn show firms_v2.rds
   ```

   ```text title="dvn answers"
   firms_v2.rds  rds  6 rows, 4 columns, 408 bytes
     columns: firm (text), year (number), sales (number), employees (number)
     row  firm     year  sales  employees
       1  Alder    2022   12.4        140
       2  Cedar    2022   30.2        410
       3  Dogwood  2023     13        150
       4  Elm      2023    8.7         90
       5  Fir      2023   33.5        425
       6  Gum      2023    5.2         61
   ```

This works for data frames, tibbles and data tables, saved with the default settings of `saveRDS` or with `compress = FALSE`. Values are compared, not types: a factor that became text is named, and its rows count as equal.

An `.RData` file from `save` can hold many objects and is not compared row by row. Save each table with `saveRDS` instead.

## If you keep versions of the file

Write it without compression, and each new version takes little space:

```r
saveRDS(firms, "data/firms.rds", compress = FALSE)
```

## Related

- [Compare two datasets that are sorted differently](/recipes/compare-files-sorted-differently/)
- [Save a data version from a Stata, R or Python script](/recipes/save-a-version-from-a-script/)
- [Stata, SAS, R, Python and Excel files](/guide/stata-sas-r-python/)
