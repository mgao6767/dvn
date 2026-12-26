---
title: Compare two datasets and ignore rounding differences
description: Compare two data files and leave out differences that come only from rounding or from how a number is written, such as 4.5 and 4.50.
---

You ran the same code again, or on another computer, and every row of the new file counts as changed. The numbers differ only in the last digits, or only in how they are written.

1. This is the comparison without help.

   ```sh
   dvn diff --no-index loans_old.csv loans_new.csv --limit 0
   ```

   ```text title="dvn answers"
   modified  loans_old.csv -> loans_new.csv  rows: 0 added, 0 removed, 12 changed (328 -> 352 bytes)
     column rate changed in all 12 rows
     0 of 12 changes shown. Next: --changes 1:12
   ```

2. Say how close two numbers must be to count as equal.

   ```sh
   dvn diff --no-index loans_old.csv loans_new.csv --tolerance 0.001
   ```

   ```text title="dvn answers"
   modified  loans_old.csv -> loans_new.csv  rows: 0 added, 0 removed, 1 changed; 12 rows, 5 columns (328 -> 352 bytes)
     changed in: rate (1)
     equal within the tolerance of 0.001: rate (11)
     11 rows have no other difference and are not counted as changed
     largest difference of a value: rate 0.25
     #  line  @@   loan  state  year  amount  rate
     1    11  ->   1010  TX     2022  409000  3.93->4.1800
   ```

   Eleven rows differ by no more than 0.001 and are not counted. One row is left, with a real change. The answer also gives the largest difference in each column, here 0.25.

## Only the way of writing differs

A CSV file is text, and `4.5` and `4.50` are different text. With a tolerance of 0, dvn compares them as numbers:

```sh
dvn diff --no-index loans_old.csv loans_padded.csv --tolerance 0
```

```text title="dvn answers"
modified  loans_old.csv -> loans_padded.csv  rows: 0 added, 0 removed, 0 changed; 12 rows, 5 columns (328 -> 340 bytes)
  equal within the tolerance of 0: rate (12)
  12 rows have no other difference and are not counted as changed
```

No row is counted as changed.

Text, dates and missing values are always compared exactly. So are codes with leading zeros in text files, such as `007`. The same option works inside a project, as in `dvn diff --tolerance 0.001`.

## Related

- [Compare two datasets that are sorted differently](/recipes/compare-files-sorted-differently/)
- [Check whether two data files are identical](/recipes/check-two-files-are-identical/)
- [When it shows more than you expect](/guide/see-changes/#when-it-shows-more-than-you-expect)
