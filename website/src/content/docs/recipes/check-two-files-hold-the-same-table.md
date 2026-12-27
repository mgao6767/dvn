---
title: Check that two files hold the same table, in any format or order
description: A Stata file and a Parquet file, or the same data sorted another way. One command gives each table an ID that is the same whenever the columns and the values are the same.
---

You saved the data again, sorted it, or converted it from Stata to Parquet. The file is now another file, byte for byte, and you want to know whether it still holds the same table.

This needs no project. dvn only reads the files.

1. Open a terminal [in the folder](/start/install/#go-to-your-folder) of the files.

2. Ask for the table ID of each.

   ```sh
   dvn show loans.dta --table-id
   ```

   ```text title="dvn answers"
   loans.dta  stata  4 rows, 4 columns, 3,207 bytes
     columns: loan (number), firm (text), rate (number), year (number)
     table ID: t1:54bf7d41a4aba0dfee652525e5085ae8a956cc0022088d4ecf41da9252683062
   ```

   ```sh
   dvn show loans_sorted.parquet --table-id
   ```

   ```text title="dvn answers"
   loans_sorted.parquet  parquet  4 rows, 4 columns, 2,767 bytes
     columns: firm (text), loan (number), year (number), rate (number)
     table ID: t1:54bf7d41a4aba0dfee652525e5085ae8a956cc0022088d4ecf41da9252683062
   ```

   The two IDs are the same, so the two files hold the same columns with the same values in the same rows. The order of the rows, the order of the columns, the format and how the file is packed do not count.

3. If the IDs differ, something differs. For two files of one format, `dvn diff --no-index old.dta new.dta` shows what.

## What the ID stands for

- **The same ID means the same table.** Every name of a column and every value of every row went into it. A row that is there twice counts twice.
- **Another ID does not always mean other data.** dvn takes no risk here. A text file holds text, so `6.0` in a CSV file is not `6`, and `007` is not `7`. A Stata or Parquet file holds numbers, and there `6.0` and `6` are one number. So a CSV file has the ID of its Stata file only if its numbers are written the short way.
- A missing value and an empty text count as the same, because a text file cannot tell them apart.
- Labels, formats of display and the types of the columns are no part of the ID.
- Lists, structures and maps that dvn reads contribute to the ID. If any values cannot be read, dvn explains why and gives no ID for the table.

The table ID is new and marked as experimental. Its definition, named `t1`, does not change: a later one would have another name at the front.

## Related

- [Check whether two data files are identical](/recipes/check-two-files-are-identical/), byte for byte
- [Compare two files that are sorted differently](/recipes/compare-files-sorted-differently/)
- [Look inside a data file](/recipes/look-inside-a-data-file/)
