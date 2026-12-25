---
title: Look inside a large data file without opening it
description: See the columns, the number of rows and any rows of a CSV, Stata, SAS, SPSS, R, Parquet or Excel file, without Stata, R or Excel.
---

Somebody sends you a file, or you find one in an old folder. You want to know what is in it without waiting for Stata, R or Excel to load it.

This needs no project, and it works for files of any size.

1. Open a terminal [in the folder with the file](/start/install/#go-to-your-folder) and show the file.

   ```sh
   dvn show survey.csv --limit 5
   ```

   ```text title="dvn answers"
   survey.csv  csv  401 lines, 5 columns, 8,938 bytes
     columns: id, age, region, income, trust
     line    id  age  region  income  trust
        2  5001   64  North    23000      5
        3  5002   31  North    18000      5
        4  5003   53  South    52500      1
        5  5004   38  North    44000      5
        6  5005   21  West     40500      7
     lines 2 to 6 of 401. Next: --rows 7:11
   ```

   The first line gives the kind of file and its size, the second the columns. Without `--limit`, you get the first 20 rows.

2. Show rows from the middle of the file.

   ```sh
   dvn show survey.csv --rows 201:205
   ```

   ```text title="Part of what dvn answers"
     line    id  age  region  income  trust
      201  5200   33  East     29500      4
      202  5201   60  North    47000      5
      203  5202   39  South    19000      4
      204  5203   22  East     39500      2
      205  5204   68  East     13500      5
     lines 201 to 205 of 401. Next: --rows 206:210
   ```

3. Show some columns only.

   ```sh
   dvn show survey.csv --rows 201:205 --columns id,income
   ```

4. A Stata file works in the same way. dvn also says what kind of values each variable holds.

   ```sh
   dvn show patients.dta
   ```

   ```text title="Part of what dvn answers"
   patients.dta  stata  8 rows, 7 columns, 5,331 bytes
     columns: patient (number), site (text), visit (date), age (number), sbp (number), treated (number), bmi (number)
     row  patient  site  visit       age  sbp  treated   bmi
       1      201  A     2024-03-04   54  132        1  27.4
       2      202  A     2024-03-04   61  145        0    31
   ```

5. See one row with each column on a line of its own.

   ```sh
   dvn show patients.dta --rows 3 --full
   ```

   ```text title="Part of what dvn answers"
     row 3
       patient: 204
       site: B
       visit: 2024-03-06
       age: 70
       sbp: 151
       treated: 1
       bmi: 29.8
     row 3 of 8. Next: --rows 4
   ```

In a CSV file the rows are counted by the lines of the file, and line 1 holds the column names. In the other formats the first row of data is row 1.

For an Excel workbook, `dvn show book.xlsx --sheet NAME` shows another sheet than the first.

## Related

- [List every saved version of a data file](/recipes/list-versions-of-a-data-file/), to look into an earlier version
- [Compare two CSV files](/recipes/compare-two-csv-files/)
- [Compare any two files](/guide/compare-two-files/)
