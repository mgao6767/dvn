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

In the script, change `year >= 2022` to `year > 2022` and save it. Which loan numbers do you expect to disappear? Before running it, check the edit.

```sh
dvn diff
```

In Python you should see these two lines. The other scripts use the same comparison.

```text title="dvn answers"
modified  eligible.py  rows: 1 added, 1 removed, 0 changed (496 -> 495 bytes)
  #  line  @@
  1    10  ---          if year >= 2022:
  2    10  +++          if year > 2022:
```

You have changed the code. The saved sample still holds five loans.

## Check the effect on the data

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

If nothing changed, run `dvn log --oneline -n 3`. If `HEAD` still sits at `baseline`, check that the script wrote the output before `dvn add` and that your terminal and program are working in the same folder.

## Did you save the code too?

```sh
dvn status -sb
```

Look for `M` beside the script name. The script staged its output only. The new data are in the history, but the edit to the code is still just in your folder. That is why `dvn diff` showed the edit and `dvn diff baseline HEAD` showed the loans.

`ahead` counts local commits since you cloned the example. The website takes no pushes. You can leave those commits in your copy.

## Put the year back

Restore `year >= 2022`. Save and run the script again, including the same steps to record the output. Compare with the **first** run again.

```sh
dvn diff baseline HEAD --key loan
```

You should have all five loans back with no row differences. Python and R can give `identical: 6 files`. That counts the input, the four scripts and your output. Stata and SAS can write a new date inside the file. In that case dvn can report that the rows agree while other parts of the file differ.

Why compare with `baseline` again? The previous commit is the broken sample. The name stays with the five loans you checked, however many times you run the script.

## Try a different rule

Suppose the first year should really have been 2021. Change the filter to `year >= 2021`. This time you want to keep the new rule **and** its output in the same commit.

Save the script. In the terminal, run the `add` command for your language **before** you run the script. When it saves the output, the usual `commit` will take both staged files.

| Language | Stage the rule | Check just the data after the run |
|---|---|---|
| Stata | `dvn add eligible.do` | `dvn diff baseline HEAD --key loan -- eligible.dta` |
| SAS | `dvn add eligible.sas` | `dvn diff baseline HEAD --key loan -- eligible.sas7bdat` |
| R | `dvn add eligible.R` | `dvn diff baseline HEAD --key loan -- eligible.rds` |
| Python | `dvn add eligible.py` | `dvn diff baseline HEAD --key loan -- eligible.csv` |

Repeat [your run](/tutorials/run-a-script/#run-the-script), including the usual terminal commands for SAS. Then use the last column. Which three loans entered the sample?

<details>
<summary>Check the new sample and the code</summary>

Loans 1001, 1002 and 1003 are all from 2021. You should have eight loans. Run `dvn diff baseline HEAD --limit 0` to see the names of both changed files. If you see only the output, check whether you staged your script before the run.

</details>

If you already keep code in Git, try [tying a Git commit to its data](/tutorials/git-lock/). For more on staging, see [saving a version from a script](/recipes/save-a-version-from-a-script/).
