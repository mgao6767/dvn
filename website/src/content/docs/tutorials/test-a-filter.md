---
title: Catch a filter that dropped a year
description: Change a line of Stata, SAS, R or Python and compare the resulting sample with the one you approved. Find the missing loans and check the repair.
sidebar:
  label: 2. Test a filter
next:
  link: /tutorials/
  label: Choose another tutorial
---

A code assistant rewrites your script. It runs without an error. The sample is still supposed to cover 2022 onwards.

Start in `loan-script` with the five loans you [saved as `baseline`](/tutorials/run-a-script/). Keep the same input file.

## Try the rewrite

In the script, change `year >= 2022` to `year > 2022` and save it. Which loan numbers do you expect to disappear?

Repeat [the run for your language](/tutorials/run-a-script/#run-the-script), including the terminal commands for SAS. Leave `baseline` where it is. The new commit is now `HEAD`.

```sh
dvn diff baseline HEAD --key loan
```

`--key loan` pairs the two versions by loan number. Here is the result for Stata.

```text title="dvn answers"
modified  eligible.dta  rows: 0 added, 3 removed, 0 changed; 5 -> 2 rows, 5 columns (3,825 -> 3,783 bytes)
  the file also differs outside its rows (labels, dates), which is not compared
  #  row  @@   loan  state  year  amount  rate
  1    1  ---  1004  NJ     2022  320000  49.8
  2    2  ---  1005  FL     2022  275000  5.15
  3    3  ---  1006  WA     2022  410000  4.85
```

All three rows marked `---` are from 2022. The remaining loans, 1007 and 1008, are both from 2023. A check that the script finished would have missed a whole year.

If nothing changed, run `dvn log --oneline -n 3`. You should see two commits. If you see only one, check that the script wrote the output before `dvn add` and that your terminal and program are working in the same folder.

## Put the year back

Restore `year >= 2022`. Save and run the script again, including the same steps to record the output. Compare with the **first** run again.

```sh
dvn diff baseline HEAD --key loan
```

You should have all five loans back with no row differences. Python and R can give `identical: 1 file`. Stata and SAS can write a new date inside the file. In that case dvn can report that the rows agree while other parts of the file differ.

Why compare with `baseline` again? The previous commit is the broken sample. The name stays with the five loans you checked, however many times you run the script.

For your own work, see [saving a version from a script](/recipes/save-a-version-from-a-script/) or [keeping code and data together with Git](/tutorials/git-lock/).
