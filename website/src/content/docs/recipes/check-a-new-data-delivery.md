---
title: Check what a new data delivery changed
description: Before you use an updated extract, list the rows that disappeared, the rows that are new and the values that were revised.
---

Your data provider sends an updated extract every quarter. Before you run your code on it, you want to know what is different from the last delivery: more rows are expected, but lost rows and revised values are worth a look.

You need a saved version of the last delivery. [Keep versions of a CSV file](/recipes/keep-versions-of-a-csv-file/) shows how.

1. Check `dvn status` for any edits you need to keep before replacing `data/loans.csv`. Put the new delivery under that same name. Compare it with the last commit.

   ```sh
   dvn diff HEAD --limit 0 -- data/loans.csv
   ```

   ```text title="dvn answers"
   modified  data/loans.csv  rows: 1 added, 1 removed, 1 changed; columns: ltv added (329 -> 392 bytes)
     changed in: rate (1)
     line 1 was taken as the column names; values in columns that came or went are not compared
     0 of 3 changes shown. Next: --changes 1:3
   ```

2. See which rows are gone.

   ```sh
   dvn diff HEAD --only removed -- data/loans.csv
   ```

   ```text title="Part of what dvn answers"
              !                                     +++
     #  line  @@   loan  state  year  amount  rate  ltv
     2     8  ---  1007  FL     2022  342000  4.96
     1 of 3 changes match --only removed
   ```

3. See which values were revised.

   ```sh
   dvn diff HEAD --only changed -- data/loans.csv
   ```

   ```text title="Part of what dvn answers"
              !                                             +++
     #  line  @@   loan  state  year  amount  rate          ltv
     1     5  ->   1004  NJ     2021  168000  49.80->4.98  0.80
     1 of 3 changes match --only changed
   ```

   `dvn diff HEAD --only added -- data/loans.csv` lists the new rows in the same way.

4. Save just this file. A note that says what came makes it easy to find later.

   ```sh
   dvn commit -m "Delivery of March: loan 1007 gone, loan 1013 and ltv new" -- data/loans.csv
   ```

   ```text title="dvn answers"
   committed fa104a61f2da  0 added, 1 modified, 0 removed; 221 bytes stored  on main
   ```

The old delivery is still in the history, so you can always [go back to it](/recipes/go-back-to-an-earlier-version/).

## If something goes wrong

**Nearly every row shows as removed and added.** The new file is probably sorted in another way. Name the column that identifies a row, as in `dvn diff HEAD --key loan --limit 0 -- data/loans.csv`. See [compare two datasets that are sorted differently](/recipes/compare-files-sorted-differently/).

## Related

- [Find the rows where one variable changed](/recipes/find-changes-in-one-column/)
- [Compare two datasets and ignore rounding differences](/recipes/ignore-rounding-differences/)
