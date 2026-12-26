---
title: Compare two Stata .dta files
description: List the observations and variables that differ between two Stata datasets from the command line, without opening Stata.
---

Both files have eight observations. Did the same eight people come back? One command shows who is missing, who is new and which value changed.

[Watch the 30-second example](/samples/dvn-stata.mp4) or try it below.

[Install dvn](/start/install/), then download these two small files into the same folder. The observations are fictional.

- [patients_old.dta](/samples/patients_old.dta) (4.6 KB)
- [patients_new.dta](/samples/patients_new.dta) (5.3 KB)

You can run this comparison without Stata or a dvn repository. dvn reads both files on your computer and leaves them alone.

1. Open a terminal [in the folder with the files](/start/install/#go-to-your-folder) and compare. The older file comes first.

   ```sh
   dvn diff --no-index patients_old.dta patients_new.dta
   ```

   ```text title="dvn answers"
   modified  patients_old.dta -> patients_new.dta  rows: 1 added, 1 removed, 1 changed; 8 rows, 7 columns; columns: bmi added (4,627 -> 5,331 bytes)
     changed in: sbp (1)
     the file also differs outside its rows (labels, dates), which is not compared
             !                                                         +++
     #  row  @@   patient  site  visit       age  sbp        treated   bmi
     1    3  ---      203  B     2024-03-05   47  128              1
     2    5  ->       206  C     2024-03-07   66  1380->138        0  26.1
     3    8  +++      209  A     2024-03-11   52  136              1  25.6
   ```

   Patient 203 is gone, patient 209 is new, and the blood pressure of patient 206 went from 1380 to 138. The `+++` above `bmi` says that this variable is new.

2. If the two files are sorted differently, name the variable that identifies an observation.

   ```sh
   dvn diff --no-index patients_old.dta patients_new.dta --key patient
   ```

   With two variables, separate them with a comma, as in `--key firm,year`.

3. To look into one of the files:

   ```sh
   dvn show patients_new.dta
   ```

   ```text title="dvn answers"
   patients_new.dta  stata  8 rows, 7 columns, 5,331 bytes
     columns: patient (number), site (text), visit (date), age (number), sbp (number), treated (number), bmi (number)
     row  patient  site  visit       age  sbp  treated   bmi
       1      201  A     2024-03-04   54  132        1  27.4
       2      202  A     2024-03-04   61  145        0    31
       3      204  B     2024-03-06   70  151        1  29.8
       4      205  B     2024-03-06   38  119        0  22.5
       5      206  C     2024-03-07   66  138        0  26.1
       6      207  C     2024-03-08   59  140        1  28.3
       7      208  C     2024-03-08   45  125        0    24
       8      209  A     2024-03-11   52  136        1  25.6
   ```

Dates are written out, and numbers are shown as they are stored, not as their value labels. A Stata file also holds labels and the time when it was written. dvn says when these differ and does not compare them.

If dvn says it skipped a [long string](/guide/stata-sas-r-python/#which-format-to-keep), `0 changed` can still mean that the text changed. In a script, use `--exit-code` to check whether the two files are identical byte for byte.

```sh
dvn diff --exit-code --no-index patients_old.dta patients_new.dta
```

The exit code is `0` for identical files and `1` for different files. Any other code means the comparison failed.

## Keep a copy before editing

In a new folder with the sample files, save the version you received.

```sh
dvn init
dvn add patients_new.dta
dvn commit -m "As received"
```

After editing `patients_new.dta`, you can take out the version you committed beside the file you edited. Choose a name that does not exist yet.

```sh
dvn checkout HEAD --output old.dta -- patients_new.dta
```

## Related

- [Keep a version history of a Stata .dta file](/recipes/stata-dta-version-history/)
- [Undo a change to a Stata .dta file](/recipes/undo-a-change-to-a-stata-dta-file/)
- [Compare two datasets and ignore rounding differences](/recipes/ignore-rounding-differences/)
