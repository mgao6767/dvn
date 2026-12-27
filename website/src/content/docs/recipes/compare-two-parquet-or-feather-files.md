---
title: Compare two Parquet or Feather files
description: List the rows and columns that differ between two Parquet files or two Feather files, as written by pandas, pyarrow or R arrow.
---

Your Python or R code writes `funds_feb.parquet`, and you still have `funds_jan.parquet` from last month. You want to see which rows and values differ without loading both into memory and writing the comparison yourself.

This needs no project and no Python. dvn only reads the two files.

1. Open a terminal [in the folder with the files](/start/install/#go-to-your-folder) and compare. The older file comes first.

   ```sh
   dvn diff --no-index funds_jan.parquet funds_feb.parquet
   ```

   ```text title="dvn answers"
   modified  funds_jan.parquet -> funds_feb.parquet  rows: 0 added, 0 removed, 2 changed; 8 rows, 4 columns (2,763 -> 2,765 bytes)
     changed in: ret (2), fund (1), assets (1)
     #  row  @@   fund      month    ret              assets
     1    5  ->   F03       2024-01  -0.015->-0.0105  40
     2    8  ->   F04->F05  2024-02  0.011->0.019     315->55
   ```

   Without a key, dvn pairs the rows that are equal and reads what lies between them in place. Row 8 holds another fund now, so it shows as a changed row.

2. Name the columns that identify a row, and dvn pairs the rows by them.

   ```sh
   dvn diff --no-index funds_jan.parquet funds_feb.parquet --key fund,month
   ```

   ```text title="dvn answers"
   modified  funds_jan.parquet -> funds_feb.parquet  rows: 1 added, 1 removed, 1 changed; 8 rows, 4 columns (2,763 -> 2,765 bytes)
     changed in: ret (1)
     #  row  @@   fund  month    ret              assets
     1    5  ->   F03   2024-01  -0.015->-0.0105      40
     2    8  +++  F05   2024-02  0.019                55
     3    8  ---  F04   2024-02  0.011               315
   ```

   Now it reads as it happened: one return was revised, fund F05 is new, and fund F04 has no row for February any more.

3. Feather files work in the same way.

   ```sh
   dvn diff --no-index funds_jan.feather funds_feb.feather
   ```

4. To look into a file:

   ```sh
   dvn show funds_feb.parquet
   ```

   ```text title="Part of what dvn answers"
   funds_feb.parquet  parquet  8 rows, 4 columns, 2,765 bytes
     columns: fund (text), month (text), ret (number), assets (number)
     row  fund  month        ret  assets
       1  F01   2024-01    0.012     120
       2  F01   2024-02   -0.004     121
   ```

If a column of whole numbers became a column of decimal numbers, dvn names the change of type. Rows with the same numbers still count as equal.

Since 0.7.1, dvn reads Brotli-compressed Parquet pages and common lists, structures and maps in both formats. An empty list `[]`, a list with one missing value `[null]` and a missing list are three different values. Parquet shows a separate column for each member of a structure. Feather shows the structure in one cell. Check the notes below the comparison for any columns dvn could not read.

## If something goes wrong

**dvn says `rows are not compared: the versions are in different formats`.** One file is Parquet and the other is Feather. Write both in the same format first.

## Related

- [Compare two datasets and ignore rounding differences](/recipes/ignore-rounding-differences/)
- [Stata, SAS, R, Python and Excel files](/guide/stata-sas-r-python/), on keeping versions of Parquet files
