---
title: See what changed between two Excel files
description: Compare two Excel workbooks sheet by sheet and list the rows and cells that differ. Works for xlsx, xlsm, xlsb and xls files.
---

A colleague sends `budget_june.xlsx`, and you still have `budget_march.xlsx`. You want to know which cells are different without clicking through both workbooks.

This needs no project. Close the workbooks in Excel first.

1. Open a terminal [in the folder with the files](/start/install/#go-to-your-folder) and compare. The older file comes first.

   ```sh
   dvn diff --no-index budget_march.xlsx budget_june.xlsx
   ```

   ```text title="dvn answers"
   modified  budget_march.xlsx -> budget_june.xlsx  rows: 1 added, 0 removed, 2 changed; 6 -> 7 rows, 4 columns (5,596 -> 5,637 bytes)
     changed in: planned (1), spent (1)
     sheet: Budget
     other sheets that differ: Hours
     to compare another sheet: --sheet NAME
     #  row  @@   item      quarter  planned     spent
     1    2  ->   Travel    Q2       4000        4210->4120
     2    4  ->   Software  Q2       1200->1500  1500
     3    7  +++  Data      Q2       2500        0
   ```

   dvn compared the first sheet, `Budget`. Two rows changed and one is new. A changed cell reads `old->new`. The answer also says that the sheet `Hours` differs.

2. Compare another sheet by its name.

   ```sh
   dvn diff --no-index budget_march.xlsx budget_june.xlsx --sheet Hours
   ```

   ```text title="dvn answers"
   modified  budget_march.xlsx -> budget_june.xlsx  rows: 1 added, 0 removed, 1 changed; 3 -> 4 rows, 3 columns (5,596 -> 5,637 bytes)
     changed in: hours (1)
     sheet: Hours
     other sheets that differ: Budget
     to compare another sheet: --sheet NAME
     #  row  @@   assistant  month  hours
     1    2  ->   Noor       May    36->38
     2    4  +++  Tomas      May    24
   ```

3. To see what is in a workbook, and which sheets it has:

   ```sh
   dvn show budget_june.xlsx
   ```

   ```text title="Part of what dvn answers"
   budget_june.xlsx  xlsx  7 rows, 4 columns, 5,637 bytes
     columns: item, quarter, planned, spent
     sheets: Budget (shown), Hours; for another: --sheet NAME
     row  item        quarter  planned  spent
       1  Travel      Q1          4000   3650
   ```

dvn compares the values of the cells. Of a formula it takes the last result that Excel stored. Formats, formulas and charts are not compared.

## If something goes wrong

**A sheet name has a space in it.** Put quotes around it: `--sheet "Q2 budget"`.

**You want to compare a sheet with a CSV file.** dvn compares a workbook only with a workbook. Save the sheet as CSV, and [compare the two CSV files](/recipes/compare-two-csv-files/).

## Related

- [Look inside a large data file without opening it](/recipes/look-inside-a-data-file/)
- [Stata, SAS, R, Python and Excel files](/guide/stata-sas-r-python/), on keeping versions of workbooks
