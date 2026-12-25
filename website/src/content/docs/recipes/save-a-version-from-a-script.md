---
title: Save a data version from a Stata, R or Python script
description: Add one line to the end of a do-file, an R script or a Python script, so that each run saves a version of the data it wrote.
---

Your script writes `data/loans.csv`. You want each run to save a version, so that you never forget.

The file must be in the history already: run `rdv init`, `rdv add data` and a first `rdv commit` once. `commit` is the word rdv uses for saving a version. Then run the script from the project folder.

## Python

```python
import subprocess
import pandas as pd

loans = pd.read_csv("data/loans.csv")
loans = loans[loans["rate"] < 20]
loans.to_csv("data/loans.csv", index=False)
subprocess.run(["rdv", "commit", "-m", "Drop loans with a rate above 20"], check=True)
```

Running it prints the answer of rdv:

```text title="rdv answers"
committed 6d0324ff564d  0 added, 1 modified, 0 removed; 195 bytes stored
```

Run it a second time, and the data is the same as before. rdv then makes no new version:

```text title="rdv answers"
unchanged 6d0324ff564d
```

## R

```r
loans <- read.csv("data/loans.csv")
loans <- loans[loans$year >= 2022, ]
write.csv(loans, "data/loans.csv", row.names = FALSE, quote = FALSE)
system2("rdv", c("commit", "-m", shQuote("Keep 2022 and later")))
```

```text title="rdv answers"
committed 79b851d1e74d  0 added, 1 modified, 0 removed; 147 bytes stored
```

## Stata

```stata
save data/loans.dta, replace
shell rdv commit -m "Winsorise at 1%"
```

## Check the result

```sh
rdv log
```

```text title="rdv answers"
commit 79b851d1e74d  2026-12-25T03:07:12Z  0 added, 1 modified, 0 removed
  data: 12caf310144a
    Keep 2022 and later
commit 6d0324ff564d  2026-12-25T03:07:11Z  0 added, 1 modified, 0 removed
  data: 786ca2704f65
    Drop loans with a rate above 20
commit b3ef9a03e8de  2026-12-25T03:07:10Z  1 added, 0 modified, 0 removed
  data: 0d52bf03cd52
    Data as received
```

Each `commit` in the list is one saved version, the latest at the top.

## If something goes wrong

**rdv says `not-a-repository`.** The script did not run in the project folder. Start it from there, or change to that folder at the top of the script.

**rdv says `file-changed-during-read`.** The script was still writing. Close or save the dataset before the line with `rdv commit`.

## Related

- [Find which rows a cleaning script dropped](/recipes/find-rows-a-script-dropped/)
- [Stata, SAS, R, Python and Excel files](/guide/stata-sas-r-python/)
