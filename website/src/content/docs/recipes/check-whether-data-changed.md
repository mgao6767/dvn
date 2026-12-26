---
title: Check whether a data file changed since you last saved it
description: Find out in one command whether any data file differs from its last saved version, and which rows differ.
---

You come back to a project after some weeks, or a script has run, and you want to know whether the data is still what you last saved.

1. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and ask.

   ```sh
   dvn status --exact
   ```

   ```text title="dvn answers"
   on main
   clean: 2 files
   ```

   `clean` means that every tracked file matches the last saved version.

2. If something changed, dvn names the file.

   ```text title="dvn answers"
   on main
   not staged: 1 file
     modified  data/survey.csv
     To commit them: dvn add PATH and then dvn commit, or dvn commit -a
   ```

3. Compare that file with the last commit. This comparison includes changes you already staged.

   ```sh
   dvn diff HEAD -- data/survey.csv
   ```

   ```text title="dvn answers"
   modified  data/survey.csv  rows: 0 added, 0 removed, 1 changed (8,938 -> 8,938 bytes)
     changed in: age (1)
     #  line  @@     id  age     region  income  trust
     1     4  ->   5003  53->35  South    52500      1
   ```

   Here the age of respondent 5003 went from 53 to 35.

Then either save the change as a new version with `dvn commit -m "Correct survey" -- data/survey.csv`, or [undo it](/recipes/undo-a-change-to-a-stata-dta-file/).

## When to use the quick check

Plain `dvn status` is handy while you work. Suppose a script changes `53` to `35` and keeps the original file time. The size is the same too, so the quick check can miss the edit. Use `--exact` after running a script like that.

## Related

- [See which rows and columns changed in a CSV file](/recipes/see-what-changed-in-a-csv-file/)
- [Check that stored data is not damaged](/recipes/check-stored-data-is-not-damaged/)
