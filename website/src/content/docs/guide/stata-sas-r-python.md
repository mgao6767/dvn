---
title: File formats and scripts
description: Compare Stata, SAS, SPSS, R, Python and Excel files, keep revisions small and save a version at the end of a script.
sidebar:
  label: File formats and scripts
---

dvn can restore any saved file byte for byte. For the formats below it can also [compare rows and columns](/guide/see-changes/). Finish writing the file before you run `dvn add`.

[Jump to the end-of-script examples](#save-a-version-at-the-end-of-a-script)

## Which format to keep

| File | What to expect |
|---|---|
| CSV, TSV and other delimited text | Small edits usually take little extra space. Keep the same delimiters and number formats. |
| Stata `.dta` | Small edits usually stay small. A new save date can change the file even when every row matches. |
| SAS `.sas7bdat` | Use `options compress=no;` before writing the dataset to keep revisions small. |
| SAS transport `.xpt` | dvn reads versions 5 and 8. Small edits usually stay small. |
| SPSS `.sav`, `.zsav` | Each revision can take about as much space as a full copy. |
| Excel `.xlsx`, `.xlsm`, `.xlsb`, `.xls` | Compare one sheet at a time. For a large table that changes often, consider saving the sheet as CSV. |
| R `.rds` | Save a data frame with `compress = FALSE` for smaller revisions. dvn can restore an `.RData` file but does not compare the objects inside it. |
| Parquet | Small edits can change much of the file. See the [settings that reduce storage](/developers/reference/#tables). |
| Feather `.feather`, `.arrow` | Budget for about a full copy per revision. |

dvn stores each distinct piece of a file once. Compression can change many pieces after a small edit. An uncompressed file may take more room on disk and less room in your version history.

## Scientific arrays and images

With dvn 0.7.0 or later, run `dvn show FILE` to see the dimensions and a sample of the values. To compare two files before starting a repository, use `dvn diff --no-index OLD NEW`.

- [NumPy, FITS, NIfTI and MRC](/developers/reference/#scientific-arrays) use the position of each value in a grid. A change to a pixel or voxel appears at its coordinates.
- [HDF5, NetCDF, NumPy archives and multi-extension FITS](/developers/reference/#several-arrays-in-a-file) can contain several datasets. dvn reports which one changed and where.
- [MATLAB workspaces](/developers/reference/#matlab-workspaces) use variable names and indices. dvn reads saved values without running MATLAB code.

## Check inputs before a script runs

In a Git project with `dvn.lock`, check the inputs against the code you have checked out. In a shell, `&&` starts the analysis only if every input named by the lock matches byte for byte.

```sh
dvn status --exit-code git:HEAD && python analysis.py
```

Use `Rscript analysis.R` in place of the Python command for R. From a CI job or an AI agent, run `dvn status --json --exit-code git:HEAD` and stop on any nonzero exit. This reads the committed lock even if a script rewrote the one on disk. With a replication package that has only the files and `dvn.lock`, use `dvn status --exit-code`.

## Save a version at the end of a script

For a complete example, [run a script in Stata, SAS, R or Python](/tutorials/run-a-script/) and check whether a change in the code dropped any observations.

Run the script from the project folder. If the project is new, run `dvn init` there once.

Leave these lines at the end of your Stata do-file, from the first run on.

```stata
save gvkey.dta, replace
shell dvn add gvkey.dta
shell dvn commit -m "Unique firms"
```

Save first. Commands such as `keep` and `drop` change the data in memory. dvn reads the file on disk.

You can run `dvn add` every time. It stages the file as it is now, even if you staged an earlier copy. `dvn commit` records everything staged. If nothing changed, dvn makes no new version. A new timestamp in a Stata file can change the file even when the observations are the same.

The same steps work in R and Python. These examples assume the `data` folder exists.

```r
# R
saveRDS(loans, "data/loans.rds", compress = FALSE)
stopifnot(system2("dvn", c("add", "data/loans.rds")) == 0)
stopifnot(system2("dvn", c("commit", "-m", shQuote("Update loans"))) == 0)
```

```python
# Python
import subprocess

loans.to_csv("data/loans.csv", index=False)
subprocess.run(["dvn", "add", "data/loans.csv"], check=True)
subprocess.run(["dvn", "commit", "-m", "Update loans"], check=True)
```

As in Git, `dvn commit -am "Update"` takes changes and removals of all tracked files. It leaves out new files, so keep `add` in the script. See how to [save just one file](/recipes/save-a-version-from-a-script/#save-just-one-file) or [check the branch before committing](/recipes/save-a-version-from-a-script/#advanced-branch-check).

## Keep the order and the format steady

Two habits keep comparisons short and versions small:

- **Sort before you save,** by the same key each time, such as firm and year.
- **Write numbers in the same way.** A script that writes `4.5` today and `4.500` tomorrow changes every row.
