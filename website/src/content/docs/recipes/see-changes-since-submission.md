---
title: See how the data changed since you submitted the paper
description: Compare today's data with the version you submitted, and get the submitted file back to run the old code on the old data.
---

The referee report is here, and a number in your tables does not come out the same any more. You named the submitted version with `dvn tag submitted`, as in [name the data version before you submit](/recipes/name-a-version-before-submitting/).

1. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and ask how today's data differs from the submitted version.

   ```sh
   dvn diff submitted --limit 0
   ```

   ```text title="dvn answers"
   modified  data/loans.csv  rows: 1 added, 1 removed, 0 changed; columns: ltv added (328 -> 392 bytes)
     line 1 was taken as the column names; values in columns that came or went are not compared
     0 of 2 changes shown. Next: --changes 1:2
   ```

2. Look at the rows.

   ```sh
   dvn diff submitted
   ```

   ```text title="dvn answers"
   modified  data/loans.csv  rows: 1 added, 1 removed, 0 changed; columns: ltv added (328 -> 392 bytes)
     line 1 was taken as the column names; values in columns that came or went are not compared
              !                                      +++
     #  line  @@   loan  state  year  amount  rate   ltv
     1     8  ---  1007  FL     2022  342000  4.96
     2    13  +++  1013  OH     2023  150000  6.90  0.90
   ```

   Since the submission, loan 1007 was dropped, loan 1013 was added, and the column `ltv` is new.

3. Write the submitted file to a new place, to run the old code on it. Your present file is not touched.

   ```sh
   dvn checkout submitted --output data/loans-submitted.csv -- data/loans.csv
   ```

   ```text title="dvn answers"
   wrote 328 bytes to data/loans-submitted.csv
   ```

## When you resubmit

Choose the revised file by name so the copy you took out above stays out of the new version. If you used more files, add those too. Save the changes before tagging.

```sh
dvn add data/loans.csv
dvn commit -m "Revised loans for resubmission"
dvn tag resubmitted
```

```text title="tag answers"
tagged c8ef6812bea9 as resubmitted
```

From then on you can compare the two rounds at any time:

```sh
dvn diff submitted resubmitted --limit 0
```

## If something goes wrong

**dvn says `unknown-revision`.** There is no version with this name. `dvn tag` lists the names you gave, and `dvn log` shows recent commits.

## Related

- [Put the data of a paper into a folder for a replication package](/recipes/replication-package-folder/)
- [Find the rows where one variable changed](/recipes/find-changes-in-one-column/)
- [Data behind a paper](/guide/papers/)
