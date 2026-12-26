---
title: See what changed in a data file
description: Read a comparison of two versions of a dataset, and find the rows and columns you care about among millions of rows.
sidebar:
  label: See what changed
---

After you [stage a file](/guide/staging/) with `dvn add`, `dvn diff` can say `identical` even though you have changes ready to commit. Choose the comparison you need.

| What you want to see | Command |
|---|---|
| All tracked changes since the last commit | `dvn diff HEAD` |
| What the next ordinary commit will save | `dvn diff --staged` |
| Changes you have yet to stage | `dvn diff` |

For a large file, start with a summary. The examples below assume you have changed the file and have yet to stage it.

```sh
dvn diff --limit 0
```

```text title="dvn answers"
modified  data/loans.csv  rows: 1 added, 1 removed, 1 changed; columns: ltv added (228 -> 272 bytes)
  changed in: rate (1)
  line 1 was taken as the column names; values in columns that came or went are not compared
  0 of 3 changes shown. Next: --changes 1:3
```

This tells you how many rows were added, removed and changed, which columns came or went, and in which columns values changed. The counts are always exact, however little is shown. Often this is enough: if you corrected one rate and it says 40,000 rows changed, something went wrong.

## Read the table

```text
           !                                            +++
  #  line  @@   loan  state  year  amount  rate         ltv
  1     5  ->   1004  NJ     2022  320000  49.8->4.98  0.80
  2     7  ---  1006  WA     2022  410000  4.85
  3     9  +++  1009  OH     2023  150000  6.90        0.90
```

| Mark | Meaning |
|---|---|
| `->` | The row changed. A changed value is written `old->new` |
| `+++` | The row is new. Above a column name, the column is new |
| `---` | The row was removed. Above a column name, the column was removed |
| `#` | The number of the change, to ask for it later |
| `line` | Where it is in the file. In Stata, SAS, R, Parquet and Excel files it says `row` |

In a terminal, added is green and removed is red. All commands [use the same colours](/help/commands/#what-the-colours-mean).

## Ask for a part

| Question | Command |
|---|---|
| Which rows are gone? | `dvn diff --only removed` |
| Which are new? | `dvn diff --only added` |
| Where did the rate change? | `dvn diff --changed-in rate` |
| The same, with two columns only? | `dvn diff --changed-in rate --columns loan,rate` |
| What are changes 101 to 200? | `dvn diff --changes 101:200` |
| What exactly is change 257, with all its columns? | `dvn diff --changes 257 --full` |

## Compare other versions

```sh
dvn diff HEAD~1 HEAD         # what the latest version changed
dvn diff HEAD~3              # your files now, with an earlier version
dvn diff submitted           # your files now, with a version you gave a name
```

The text after `#` is a remark. You don't have to type it. With several files, add a file name at the end to see only that one: `dvn diff -- data/loans.csv`.

## When it shows more than you expect

**The rows are in another order.** dvn pairs rows in the order of the file, because a file in another order is another file. Say which columns identify a row, and it finds the rows wherever they are:

```sh
dvn diff --key firm,year
```

If two rows have the same firm and year, dvn says so and names them. Then add another column.

**A column has a new name.** It counts as one column removed and one added, because dvn doesn't guess. Tell it both names, the old one first:

```sh
dvn diff --rename rate int_rate
```

**All values of a column changed.** That is often a matter of format: `4.50` and `4.5` are different text in a CSV file. Rounding is another reason. This takes numbers for equal that differ by no more than 0.001, and gives the largest difference in each column:

```sh
dvn diff --tolerance 0.001
```

With `--tolerance 0`, only the way a number is written doesn't matter.

**A column name has a space or a comma in it.** Put quotes around it: `--key "firm id"`. In a list, a name with a comma needs double quotes inside single ones: `--columns 'loan,"rate, adjusted"'`. You can also use the numbers of the columns, as in `--columns 1,4`.
