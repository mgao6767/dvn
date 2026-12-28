---
title: Keep a version history of a Stata .dta file
description: Save each version of a Stata dataset and see which observations and variables changed between two saves. No Git needed.
---

You have a Stata dataset, `data/patients.dta`, and your do-files replace it with `save, replace`. You want to keep each state of it, and to see what a do-file changed.

1. Open a terminal [in your project folder](/start/install/#go-to-your-folder). Tell dvn to look after the folder, and name the file.

   ```sh
   dvn init
   dvn add data/patients.dta
   ```

2. Save the first version. `commit` is the word dvn uses for saving a version, and the text after `-m` is your note.

   ```sh
   dvn commit -m "Patients as exported from the clinic system"
   ```

   ```text title="dvn answers"
   committed 3e0200c3a404  1 added, 0 modified, 0 removed; 0 bytes stored  on main
   ```

3. Run your do-file in Stata as always. Close the dataset, then ask how much changed.

   ```sh
   dvn diff HEAD --limit 0 -- data/patients.dta
   ```

   ```text title="dvn answers"
   modified  data/patients.dta  rows: 1 added, 1 removed, 1 changed; 8 rows, 7 columns; columns: bmi added (4,627 -> 5,331 bytes)
     changed in: sbp (1)
     the file also differs outside its rows (labels, dates), which is not compared
     0 of 3 changes shown. Next: --changes 1:3
   ```

   One observation was added, one was removed, one changed in `sbp`, and the variable `bmi` is new.

4. Look at the changes themselves.

   ```sh
   dvn diff HEAD -- data/patients.dta
   ```

   ```text title="dvn answers"
   modified  data/patients.dta  rows: 1 added, 1 removed, 1 changed; 8 rows, 7 columns; columns: bmi added (4,627 -> 5,331 bytes)
     changed in: sbp (1)
     the file also differs outside its rows (labels, dates), which is not compared
             !                                                         +++
     #  row  @@   patient  site  visit       age  sbp        treated   bmi
     1    3  ---      203  B     2024-03-05   47  128              1
     2    5  ->       206  C     2024-03-07   66  1380->138        0  26.1
     3    8  +++      209  A     2024-03-11   52  136              1  25.6
   ```

   `---` is a removed observation and `+++` a new one. `->` is a changed one, with the old and the new value: the blood pressure of patient 206 was 1380 and is now 138. The `+++` above `bmi` marks the new variable.

5. If this is what you wanted, use the same two commands to save the next version.

   ```sh
   dvn add data/patients.dta
   dvn commit -m "Correct a blood pressure, add BMI"
   ```

If you use `save` with a new filename, run `dvn add` for that file first. The [do-file example](/recipes/save-a-version-from-a-script/#stata) uses the same commands on every run.

Dates are written out, as in `2024-03-05`. A Stata file also holds things outside its rows, such as labels and the time when it was written. dvn says when these differ and does not compare them.

## Find the commit that changed one observation

You can follow the blood pressure of patient 206 through the saved versions without knowing which two to compare.

```sh
dvn log --key patient=206 --columns sbp -- data/patients.dta
```

Under `Correct a blood pressure, add BMI`, look for the change in `sbp`.

```text
data/patients.dta  patient=206  sbp: 1380 -> 138
```

If each patient has several visits, include the visit in the key, for example `--key patient=206,visit=2024-03-07`. A key that matches two observations in a version stops the search.

## If something goes wrong

**dvn says `file-changed-during-read`.** Stata was still writing the file. Wait until the do-file has finished and run the command again.

## Related

- [Undo a change to a Stata .dta file](/recipes/undo-a-change-to-a-stata-dta-file/)
- [Compare two Stata .dta files](/recipes/compare-two-stata-dta-files/)
- [Save a data version from a Stata, R or Python script](/recipes/save-a-version-from-a-script/)
- [Stata, SAS, R, Python and Excel files](/guide/stata-sas-r-python/)
