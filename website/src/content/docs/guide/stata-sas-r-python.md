---
title: Stata, SAS, SPSS, R, Python and Excel files
description: Which file formats dvn understands, how to keep new versions small, and how to save a version from a Stata, R or Python script.
sidebar:
  label: Stata, SAS, R, Python and Excel
---

dvn works on the files that your programs write. Close a dataset that is open for writing before you save a version.

## Which format to keep

| Program | File | Rows and columns | New versions stay small |
|---|---|---|---|
| Any | CSV and other delimited text | Yes | Yes |
| Stata | `.dta` | Yes | Yes |
| SAS | `.sas7bdat` | Yes | Yes, if it is not compressed |
| SAS | `.xpt` transport files, versions 5 and 8 | Yes | Yes |
| R, Python | Parquet | Yes | No |
| Excel | `.xlsx`, `.xlsm`, `.xlsb`, `.xls` | Yes, one sheet at a time | No |
| R | `.rds` with a data frame | Yes | Yes, if it is not compressed |
| SPSS | `.sav`, `.zsav` | Yes | No |
| R, Python | Feather (`.feather`, `.arrow`) | Yes | No |
| R | `.RData` | No | No |

Every file can be kept and comes back exactly. The table says what else you get.

**Stata long strings.** In 0.6.1 and earlier, dvn skips `strL` variables when comparing observations. Newer builds read [long strings stored as text](/developers/reference/#tables) within the reader's limits. If dvn names a variable it skipped, the row counts cover only the values it compared.

**Why compressed files take more room.** After a small change, a compressed file looks different almost everywhere, so each version costs about as much as a full copy. dvn compresses what it stores by itself, so keep your files uncompressed if you can.

- **SAS:** `options compress=no;` before you write the dataset.
- **Excel:** dvn shows the rows that changed in a workbook, but each version costs a full copy. For a large table, save the sheet as CSV and let dvn keep that.
- **R:** `saveRDS(loans, "data/loans.rds", compress = FALSE)`. An `.RData` file can hold many objects, so save each table with `saveRDS` instead.
- **Parquet:** some [settings](/developers/reference/#tables) keep the change small.

## Save a version at the end of a script

Run the script from the project folder. If the project is new, run `dvn init` there once.

Leave these lines at the end of your Stata do-file, from the first run on.

```stata
save gvkey.dta, replace
shell dvn add gvkey.dta
shell dvn commit -m "Unique firms"
```

Save first. Commands such as `keep` and `drop` change the data in memory. dvn reads the file on disk.

You can run `dvn add` every time. It stages the file as it is now, even if you staged an earlier copy. `dvn commit` records everything staged. If nothing changed, dvn makes no new version. Stata can write a new timestamp inside a file even when the observations are the same. That changes its bytes.

These examples use dvn's own index. With [`dvn git on`](/recipes/track-data-alongside-a-git-repository/), `add` tracks the file and `commit` reads all tracked files by default.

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
