---
title: Keep both results with their data
description: Put the submitted calculation and a revision on separate local branches. Compare the results by year, trace the change to one loan and recover a matching pair of files.
sidebar:
  label: 2. Reproduce a result
next:
  link: /tutorials/
  label: Choose another tutorial
---

A reviewer wants to reproduce your original result. Your co-author wants to work with the revised data. Both expect the input to be called `loans.csv` and the result to be called `totals.csv`.

You can give them both the same file names. Put each pair on a **branch**, a line of work you can return to by name. Switching branches changes which pair is in your folder.

Continue in `loan-review` from [the first lesson](/tutorials/pull-a-revision/). You need the two tags `received` and `friday`. Everything from here on works offline.

## Reproduce the submission

```sh
dvn switch -c submitted received
dvn show loans.csv --columns loan,year,amount
```

`-c` creates a branch. `submitted` is the name you chose for it and `received` says where it starts. Check that loan 1006 is back. Its $410,000 should count towards 2022.

Use a plain text editor to make a file called `totals.csv` beside `loans.csv`. Give it a header and one row. Leave the thousands separators out so commas separate only the columns.

```text title="totals.csv"
year,loans,amount
2022,3,1005000
```

Save and close the file. Record the result on this branch.

```sh
dvn add totals.csv
dvn commit -m "Reproduce the submitted total for 2022"
```

You added only the new file. The commit also keeps the version of `loans.csv` you started from. You can check both files in the commit.

```sh
dvn show HEAD:loans.csv --columns loan,year,amount
dvn show HEAD:totals.csv
```

## Recalculate with Friday's data

Before you switch, predict what will happen to `totals.csv`. Did the provider include your calculation in Friday's delivery?

```sh
dvn switch -c revised friday
dvn status -sb
```

The switch should report that it removed `totals.csv`. You started this branch from the provider's file, before adding any calculation of your own. Your first result is safe. Read it straight from `submitted`.

```sh
dvn show submitted:totals.csv
dvn show loans.csv --columns loan,year,amount
```

Now make a new `totals.csv` for 2022. Use the same three columns. Count the loans in your current file and add their amounts before you open the answer.

<details>
<summary>Check the contents of the revised totals.csv</summary>

```text title="totals.csv"
year,loans,amount
2022,2,595000
```

Only loans 1004 and 1005 remain from 2022. The extra column in Friday's file has no bearing on this sum.

</details>

Save and close the file, then record this result on `revised`.

```sh
dvn add totals.csv
dvn commit -m "Recalculate the 2022 total with the new register"
```

## Trace the change from the result to the input

Each row of `totals.csv` describes one year. Use `year` as its key. The file name after `--` limits the comparison to that file.

```sh
dvn diff submitted revised --key year -- totals.csv
```

```text title="dvn answers"
modified  totals.csv  rows: 0 added, 0 removed, 1 changed; 1 row, 3 columns (35 -> 34 bytes)
  changed in: loans (1), amount (1)
  #  line  @@   year  loans  amount
  1     2  ->   2022  3->2   1005000->595000
```

Your editor may give different byte counts. Look for one fewer loan and a fall of $410,000.

Which key would you use to explain the fall from `loans.csv`? Using `year` there would match several loans to the same year.

```sh
dvn diff submitted revised --key loan -- loans.csv
```

Find the removed row for 1006. Its amount accounts for the entire change in your result.

## Hand the right pair to each person

You are still on `revised`. A comparison reads both branches and leaves the files in place. Try switching to the submission and back.

```sh
dvn switch submitted
dvn show totals.csv
dvn switch revised
dvn show totals.csv
```

You should see 1005000 and then 595000. Each switch also brought back the corresponding `loans.csv`. You can run the same analysis on either pair without editing any paths.

Both branches live on this computer. To let someone else work on a copy, [practise sharing changes](/tutorials/share-changes/). If the calculation is in a script that already lives in Git, [tie the report to its data with a Git tag](/tutorials/git-lock/).
