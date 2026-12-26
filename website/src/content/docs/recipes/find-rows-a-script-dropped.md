---
title: Find which rows a cleaning script dropped
description: After a cleaning script has run, list the observations it removed from a CSV, Stata or other data file, and count them exactly.
---

Your cleaning script filters `data/survey.csv`. The file has fewer rows afterwards, and you want to see which ones are gone, to check that the filter did what you meant.

Before running the script, save the original survey. These commands work even if the file is new to the project.

```sh
dvn add data/survey.csv
dvn commit -m "Survey as collected"
dvn log -n 1 --oneline
```

Note the ID and run the script. If the script also commits its output, use the ID you noted in place of `HEAD` below. Otherwise `HEAD` still names the original version.

1. Count what changed.

   ```sh
   dvn diff HEAD --limit 0 -- data/survey.csv
   ```

   ```text title="dvn answers"
   modified  data/survey.csv  rows: 0 added, 42 removed, 0 changed (8,938 -> 8,096 bytes)
     0 of 42 changes shown. Next: --changes 1:42
   ```

   The script removed 42 rows and changed none.

2. List the removed rows. `--limit 5` shows the first five.

   ```sh
   dvn diff HEAD --only removed --limit 5 -- data/survey.csv
   ```

   ```text title="dvn answers"
   modified  data/survey.csv  rows: 0 added, 42 removed, 0 changed (8,938 -> 8,096 bytes)
     #  line  @@     id  age  region  income  trust
     1    12  ---  5011   67  North               7
     2    30  ---  5029   14  North    43000      3
     3    31  ---  5030   17  West     22000      2
     4    36  ---  5035   16  East     69500      2
     5    37  ---  5036   17  North    28000      6
     42 of 42 changes match --only removed
     5 of them shown. Next: --changes 6: --only removed
   ```

   Respondent 5011 has no income, and the others are under 18. That is what this script was meant to drop.

3. Go on in the list with `--changes`. Each change keeps its number in the column `#`, and `38:` means from change 38 on.

   ```sh
   dvn diff HEAD --only removed --changes 38: --limit 5 -- data/survey.csv
   ```

   ```text title="Part of what dvn answers"
      #  line  @@     id  age  region  income  trust
     38   389  ---  5388   15  South    61500      7
     39   391  ---  5390   67  North               4
     40   394  ---  5393   22  West                5
     41   397  ---  5396   14  North               7
     42   399  ---  5398   16  South    45000      4
   ```

4. In a file with many columns, show only those you need.

   ```sh
   dvn diff HEAD --only removed --columns id,age,income --limit 5 -- data/survey.csv
   ```

   ```text title="Part of what dvn answers"
     #  line  @@     id  age  income
     1    12  ---  5011   67
     2    30  ---  5029   14   43000
     3    31  ---  5030   17   22000
     4    36  ---  5035   16   69500
     5    37  ---  5036   17   28000
   ```

Without `--limit`, dvn lists up to 100 changes and says how to see the next ones.

## If something goes wrong

**The summary says that hundreds of rows changed in `the line break only`.** The script wrote the file with other line endings than before, which happens when a file moves between Windows and other systems. dvn counts these rows and does not list them. The counts of added and removed rows are still right.

**Rows show as removed and added again.** The script also sorted the file. Add the column that identifies a row: `dvn diff HEAD --only removed --key id -- data/survey.csv`.

## Related

- [Find the rows where one variable changed](/recipes/find-changes-in-one-column/)
- [Undo a change to a Stata .dta file](/recipes/undo-a-change-to-a-stata-dta-file/)
- [Save a data version from a Stata, R or Python script](/recipes/save-a-version-from-a-script/)
