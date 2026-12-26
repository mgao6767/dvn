---
title: Find the rows where one variable changed
description: After a recode or a correction, list only the rows in which one column changed, with the old and the new value side by side.
---

A script recoded `income` in `data/survey.csv`, and something else changed too. You want to see the rows where one variable changed, and nothing else.

Here `HEAD` is the version just before the script ran. If you have already committed the new data, find the earlier ID in `dvn log -- data/survey.csv` and use it in place of `HEAD`.

1. Ask in which columns values changed.

   ```sh
   dvn diff HEAD --limit 0 -- data/survey.csv
   ```

   ```text title="dvn answers"
   modified  data/survey.csv  rows: 0 added, 0 removed, 53 changed (8,938 -> 8,937 bytes)
     changed in: income (52), region (1)
     0 of 53 changes shown. Next: --changes 1:53
   ```

   53 rows changed: 52 of them in `income` and one in `region`.

2. List the rows that changed in `income`.

   ```sh
   dvn diff HEAD --changed-in income --limit 5 -- data/survey.csv
   ```

   ```text title="dvn answers"
   modified  data/survey.csv  rows: 0 added, 0 removed, 53 changed (8,938 -> 8,937 bytes)
     changed in: income (52), region (1)
     #  line  @@     id  age  region  income        trust
     1     7  ->   5006   54  West    68000->60000      3
     2     9  ->   5008   52  East    65000->60000      6
     4    19  ->   5018   45  West    67500->60000      1
     5    36  ->   5035   16  East    69500->60000      2
     6    38  ->   5037   47  South   67000->60000      3
     52 of 53 changes match --changed-in income
     5 of them shown. Next: --changes 7: --changed-in income
   ```

   Incomes above 60000 were set to 60000.

3. Show only the columns you care about.

   ```sh
   dvn diff HEAD --changed-in income --columns id,income --limit 5 -- data/survey.csv
   ```

   ```text title="Part of what dvn answers"
     #  line  @@     id  income
     1     7  ->   5006  68000->60000
     2     9  ->   5008  65000->60000
     4    19  ->   5018  67500->60000
     5    36  ->   5035  69500->60000
     6    38  ->   5037  67000->60000
   ```

4. Look at the change you did not expect.

   ```sh
   dvn diff HEAD --changed-in region -- data/survey.csv
   ```

   ```text title="Part of what dvn answers"
     #  line  @@     id  age  region       income  trust
     3    11  ->   5010   67  South->West   30500      4
     1 of 53 changes match --changed-in region
   ```

The first lines always count all changes, whatever you filter. To name several columns, separate them with commas: `--changed-in income,region`.

## If something goes wrong

**A column name has a space in it.** Put quotes around it, as in `--changed-in "household income"`. The number of the column works too: `--changed-in 4`.

## Related

- [Find which rows a cleaning script dropped](/recipes/find-rows-a-script-dropped/)
- [Compare datasets with many columns](/recipes/compare-datasets-with-many-columns/)
- [See what changed](/guide/see-changes/)
