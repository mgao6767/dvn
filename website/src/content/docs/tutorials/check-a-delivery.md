---
title: Did only one interest rate change?
description: Compare two CSV files before replacing a spreadsheet. Find a missing loan even when both files have the same number of rows. No Git or project setup needed.
sidebar:
  label: 1. Check a new delivery
prev:
  link: /tutorials/
  label: Choose a tutorial
---

A colleague writes, “I fixed the decimal point on loan 1004. Use this file instead.” Both spreadsheets have eight loans. You want to check the correction before you replace anything.

## Put the two files together

1. [Install dvn](/start/install/) if you haven't already.
2. Make an empty folder called `loan-check` outside any other project. Download <a href="/samples/loans.csv" download>loans.csv</a> and <a href="/samples/loans-corrected.csv" download>loans-corrected.csv</a> into it. Keep both names.
3. [Open a terminal in that folder](/start/install/#go-to-your-folder). On Windows, click the address bar in File Explorer, type `powershell` and press Enter.

A CSV is a table saved as plain text. You can open these files in Excel to look at them. Close them without saving so you compare exactly what arrived.

## Match the loans

Paste this line into the terminal and press Enter.

```sh
dvn diff --no-index loans.csv loans-corrected.csv --key loan
```

The old file comes first. `--no-index` tells dvn to compare the two files directly. Each loan number appears once in each file that contains it, so `--key loan` can match the loans even if somebody sorted the rows.

```text title="dvn answers"
modified  loans.csv -> loans-corrected.csv  rows: 1 added, 1 removed, 1 changed; 8 rows, 6 columns; columns: ltv added (228 -> 272 bytes)
  changed in: rate (1)
  line 1 was taken as the column names
           !                                            +++
  #  line  @@   loan  state  year  amount  rate         ltv
  1     5  ->   1004  NJ     2022  320000  49.8->4.98  0.80
  2     9  +++  1009  OH     2023  150000  6.90        0.90
  3     7  ---  1006  WA     2022  410000  4.85
```

Read the `->` row first. The rate on loan 1004 went from 49.8 to 4.98, as promised.

**Would you replace the original?** Find the loan marked `---` and the one marked `+++` before you decide.

<details>
<summary>Check your answer</summary>

Loan 1006 disappeared and loan 1009 arrived. That explains how the count stayed at eight. The `+++` above `ltv` also marks a new column. Ask your colleague whether those changes belong in this delivery.

</details>

If dvn cannot find a file, type `ls` in the same window. Both names should appear. Check whether your browser added `(1)` to a name.

## Keep the originals

The comparison left both files alone. In the [second lesson](/tutorials/save-a-correction/) you will keep the eight original loans, fix the rate and get the first file back whenever you need it.
