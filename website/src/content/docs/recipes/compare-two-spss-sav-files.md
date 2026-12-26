---
title: Compare two SPSS .sav files
description: List the cases and variables that differ between two SPSS data files (.sav or .zsav) from the command line, without opening SPSS.
---

You have two SPSS files, `wave1.sav` and `wave1_checked.sav`, and want to know which cases and values differ.

This needs no project and no SPSS. dvn only reads the two files.

1. Open a terminal [in the folder with the files](/start/install/#go-to-your-folder).

2. Compare them, and name the variable that identifies a case. The older file comes first.

   ```sh
   dvn diff --no-index wave1.sav wave1_checked.sav --key respondent
   ```

   ```text title="dvn answers"
   modified  wave1.sav -> wave1_checked.sav  rows: 1 added, 1 removed, 2 changed; 6 rows, 5 columns (951 -> 951 bytes)
     changed in: trust (1), satisfied (1)
     #  row  @@   respondent  region  answered    trust  satisfied
     1    2  ->          302  South   2024-05-02  2->3   3
     2    4  ->          304  West    2024-05-03  3      .->4
     3    6  +++         307  South   2024-05-09  5      4
     4    5  ---         305  North   2024-05-06  1      2
   ```

   Two cases changed: the trust score of respondent 302 went from 2 to 3, and a missing value of respondent 304, written `.`, is now 4. Respondent 307 is new, and respondent 305 is gone.

3. To look into one of the files:

   ```sh
   dvn show wave1_checked.sav
   ```

   ```text title="dvn answers"
   wave1_checked.sav  spss  6 rows, 5 columns, 951 bytes
     columns: respondent (number), region (text), answered (date), trust (number), satisfied (number)
     row  respondent  region  answered    trust  satisfied
       1         301  North   2024-05-02      4          3
       2         302  South   2024-05-02      3          3
       3         303  East    2024-05-03      5          4
       4         304  West    2024-05-03      3          4
       5         306  East    2024-05-07      4          5
       6         307  South   2024-05-09      5          4
   ```

Numbers are shown as they are stored. A row says `1` and not the value label that SPSS shows for it. Dates are written out. If only labels or formats differ, dvn says so and counts the rows as equal.

## If something goes wrong

**Cells hold the values of two different cases, such as `305->307`.** Without `--key`, dvn pairs the cases that are equal in both files and reads what lies between them in place. A case that was replaced where another one stood then shows as one changed row. Add `--key` with the variable that identifies a case, and it shows as one case removed and one added.

**dvn says that the key does not tell the rows apart.** Two cases have the same value in that variable. Add a second one, as in `--key respondent,wave`.

## Related

- [Compare two datasets that are sorted differently](/recipes/compare-files-sorted-differently/)
- [Look inside a large data file without opening it](/recipes/look-inside-a-data-file/)
