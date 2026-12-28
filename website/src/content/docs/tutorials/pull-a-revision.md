---
title: Did lending pass a million dollars?
description: Clone a public dataset, inspect a revision before taking it and pull it into your copy. Check which edit changed a published result.
sidebar:
  label: 1. Pull a revision
prev:
  link: /tutorials/
  label: Choose a tutorial
---

Your report says the loans issued in 2022 totalled just over a million dollars. On Friday the provider sends a correction to one interest rate. A colleague recalculates the total and gets less than $600,000.

Could a change to a rate explain that? You have both deliveries. Find out what happened before you revise the report.

## Start with the data behind the report

[Install dvn](/start/install/) and [open a terminal](/start/install/#go-to-your-folder) in a folder outside any other project. If you cloned the example on the [tutorials page](/tutorials/), skip the first command.

```sh
dvn clone -b first https://mgao6767.github.io/dvn/samples/loans.dvn loan-review
```

`clone` copies the project and its history. The website has two branches. `-b first` puts the original file in your folder. Without it you would start with Friday's file on `main`.

```sh
cd loan-review
dvn show loans.csv --columns loan,year,amount
```

```text title="dvn answers"
loans.csv  csv  9 lines, 5 columns, 228 bytes
  columns: loan, year, amount
  line  loan  year  amount
     2  1001  2021  240000
     3  1002  2021  515000
     4  1003  2021  180000
     5  1004  2022  320000
     6  1005  2022  275000
     7  1006  2022  410000
     8  1007  2023  199000
     9  1008  2023  225000
```

Line 1 holds the column names. There are eight loans. Add the amounts on lines 5, 6 and 7. You should get **$1,005,000**.

## Check what is coming

The name `origin` refers to the website you cloned. `origin/main` is the latest version you got from its main branch. `HEAD` is the version you are working on.

```sh
dvn diff HEAD origin/main --key loan --limit 0
```

```text title="dvn answers"
modified  loans.csv  rows: 1 added, 1 removed, 1 changed; 8 rows, 6 columns; columns: ltv added (228 -> 272 bytes)
  changed in: rate (1)
  line 1 was taken as the column names
  0 of 3 changes shown. Next: --changes 1:3 --key loan
```

`--limit 0` counts changes without printing the rows. That is useful when the full comparison might fill the screen. Here you can already rule out one explanation. None of the loans present in **both** deliveries changed its amount. Where else could $410,000 have gone?

## Pull the revision

Close the CSV if you opened it in a spreadsheet. In your practice folder, take the provider's `main` into your current branch.

```sh
dvn pull origin main
dvn log --oneline
```

Since 0.8, `dvn pull` stops by default if it would have to combine two lines of work. Here your file simply moves forward. You can see `up to date: nothing new at origin` and then `moved first forward`. The clone already downloaded both commits. This step puts the newer file on disk.

Why name `origin main`? Your branch `first` follows the provider's `first`, which stays at the original delivery so the next reader can start there too. A plain `dvn pull` on a regular clone of `main` follows `main`.

Two tags in the log give the deliveries permanent names for this exercise, `received` and `friday`. Use them to repeat a comparison after moving on.

## Account for the difference

First look for the loan that left, then the one that entered. Decide whether each belongs in the 2022 total.

```sh
dvn diff received friday --key loan --only removed
dvn diff received friday --key loan --only added
```

<details>
<summary>Check your calculation</summary>

Loan 1006 was for $410,000 in 2022. Its removal takes the total from $1,005,000 to **$595,000**. Loan 1009 adds $150,000 in 2023, so it contributes nothing to the 2022 total. Counting rows would miss the substitution.

</details>

What about the correction the provider told you about?

```sh
dvn diff received friday --key loan --only changed
```

Loan 1004's rate went from 49.8 to 4.98. Its amount stayed at $320,000. You can explain the two totals now. You still need to ask the provider whether loan 1006 should have been removed.

## Trace one loan

Suppose you know the loan number but have forgotten which delivery changed it. Search the history by loan number and ask for just the column you care about.

```sh
dvn log --key loan=1004 --columns rate -- loans.csv
dvn log --key loan=1006 --columns amount -- loans.csv
```

Read each answer from the newest commit down. In the commit tagged `friday`, look for these two lines, one in each answer.

```text
loans.csv  loan=1004  rate: 49.8 -> 4.98
loans.csv  loan=1006  amount: 410000 -> (absent)  removed
```

The loan number identifies the row even if the provider sorts the file differently. It must be unique in each version you check.

## Try another year

What was the total for 2023 in each delivery? You can read either file without changing the one in your folder.

```sh
dvn show received:loans.csv --columns loan,year,amount
dvn show friday:loans.csv --columns loan,year,amount
```

<details>
<summary>Check the two totals</summary>

Loans 1007 and 1008 totalled $424,000. Loan 1009 raised the total to $574,000. The same revision lowered one year's total and raised the other.

</details>

The provider's website accepts reads only. Your folder is yours to change. In [the next lesson](/tutorials/reproduce-a-result/) you will save both calculations locally and check which input produced each one.
