---
title: Compare any two data files
description: "Compare two CSV, Stata, SAS, SPSS, R, Parquet or Excel files row by row. No project and no Git needed: two files are enough."
sidebar:
  label: Compare any two files
---

You received `loans_v2.csv` and want to know how it differs from `loans_v1.csv`. This works in any folder, without `dvn init`:

```sh
dvn diff --no-index loans_v1.csv loans_v2.csv
```

The old file comes first. dvn only reads the two files and changes nothing. [See what changed](/guide/see-changes/) explains the answer, and all options there work here too, such as `--limit 0` for the summary.

To try it, [compare two files with eight loans each](/tutorials/check-a-delivery/).

## Which files go together

| Pair | Rows compared? |
|---|---|
| Two CSV or other text files | Yes |
| Two Stata files, two SAS files, two R files (`.rds`), two SPSS files, two Parquet files, two Feather files | Yes |
| A Stata and a SAS file | Yes, by the names of the columns |
| CSV and Stata, CSV and Parquet | No. Save both in the same format first |
| Two Excel workbooks (`.xlsx`, `.xlsb` or `.xls`) | Yes, one sheet at a time. `--sheet NAME` picks another one than the first |
| Excel and CSV | No. Save the sheet as CSV first |

## Look into one file

To see the columns and the first rows of a file without opening a statistics program:

```sh
dvn show loans.dta
dvn show loans.dta --rows 501:520 --columns loan,rate
```

It works for CSV, Stata, SAS, SPSS, R (`.rds`), Parquet and Feather files of any size, and for Excel workbooks: `dvn show book.xlsx --sheet Notes`.

`dvn show loans.dta --table-id` gives the table an ID instead of rows. Two files with the same ID hold the same columns and values, whatever their format and the order of their rows. See [the recipe](/recipes/check-two-files-hold-the-same-table/).

## Are two files the same?

If they are, dvn says `identical`. A text file can hold the same numbers and still differ, for example with `4.5` in one and `4.50` in the other. dvn then shows these rows as changed, unless you add `--tolerance 0`.

If the files are sorted differently, name the columns that identify a row: `--key firm,year`. If a column was renamed, give both names: `--rename rate int_rate`. [More about both](/guide/see-changes/#when-it-shows-more-than-you-expect)
