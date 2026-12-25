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

**Why compressed files take more room.** After a small change, a compressed file looks different almost everywhere, so each version costs about as much as a full copy. dvn compresses what it stores by itself, so keep your files uncompressed if you can.

- **SAS:** `options compress=no;` before you write the dataset.
- **Excel:** dvn shows the rows that changed in a workbook, but each version costs a full copy. For a large table, save the sheet as CSV and let dvn keep that.
- **R:** `saveRDS(loans, "data/loans.rds", compress = FALSE)`. An `.RData` file can hold many objects, so save each table with `saveRDS` instead.
- **Parquet:** some [settings](/developers/reference/#tables) keep the change small.

## Save a version at the end of a script

A script that writes the data can save it too, so you never forget. The computer must find the project folder, so run the script from there.

```stata
* Stata
save data/loans.dta, replace
shell dvn commit -a -m "Winsorise at 1%"
```

```r
# R
saveRDS(loans, "data/loans.rds", compress = FALSE)
system2("dvn", c("commit", "-a", "-m", shQuote("Winsorise at 1%")))
```

```python
# Python
import subprocess
loans.to_csv("data/loans.csv", index=False)
subprocess.run(["dvn", "commit", "-a", "-m", "Winsorise at 1%"], check=True)
```

With `-a`, the version takes every tracked file as it is now. If nothing changed, dvn makes no new version. A file must have been added once with `dvn add`.

## Keep the order and the format steady

Two habits keep comparisons short and versions small:

- **Sort before you save,** by the same key each time, such as firm and year.
- **Write numbers in the same way.** A script that writes `4.5` today and `4.500` tomorrow changes every row.
