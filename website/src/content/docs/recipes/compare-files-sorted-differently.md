---
title: Compare two datasets that are sorted differently
description: Compare two data files whose rows are in another order by matching rows on an ID column, as a merge on a key does.
---

You compare two files and nearly every row is listed as removed and added. The data is the same, but one file is sorted by loan and the other by state.

dvn pairs rows in the order of the file, because a file in another order is another file. You can tell it which column identifies a row.

1. This is what it looks like without help.

   ```sh
   dvn diff --no-index loans.csv loans_by_state.csv --limit 0
   ```

   ```text title="dvn answers"
   modified  loans.csv -> loans_by_state.csv  rows: 8 added, 8 removed, 0 changed (328 -> 328 bytes)
     0 of 16 changes shown. Next: --changes 1:16
   ```

2. Name the column that identifies a row.

   ```sh
   dvn diff --no-index loans.csv loans_by_state.csv --key loan
   ```

   ```text title="dvn answers"
   modified  loans.csv -> loans_by_state.csv  rows: 0 added, 0 removed, 1 changed; 12 rows, 5 columns (328 -> 328 bytes)
     changed in: amount (1)
     rows that both versions have are in another order
     #  line  @@   loan  state  year  amount          rate
     1     9  ->   1009  NY     2022  337000->342000  3.71
   ```

   Now dvn finds each loan wherever it stands. One amount differs, and a line says that the rows are in another order.

If one column is not enough to identify a row, name several: `--key firm,year`.

The same option works inside a project, as in `dvn diff --key loan`, and for Stata, SAS, SPSS, R, Parquet, Feather and Excel files.

## If something goes wrong

**dvn says that the key does not tell the rows apart.**

```sh
dvn diff --no-index loans.csv loans_by_state.csv --key state
```

```text title="dvn answers"
modified  loans.csv -> loans_by_state.csv  bytes: 328 replaced by 328 (328 -> 328 bytes)
  rows are not compared: the key state does not tell the rows apart: lines 2 and 10 of the old version have the same one, and 3 more repeat one. Add a column to --key
  to list the edits: --bytes
```

Several rows have the same value in the key. Add a column until each row has its own, as in `--key state,loan`.

**A column name has a space in it.** Put quotes around the name: `--key "loan id"`.

## Related

- [Compare two files after a column was renamed](/recipes/compare-after-renaming-a-column/)
- [Compare two datasets and ignore rounding differences](/recipes/ignore-rounding-differences/)
- [When it shows more than you expect](/guide/see-changes/#when-it-shows-more-than-you-expect)
