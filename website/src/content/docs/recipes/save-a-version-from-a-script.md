---
title: Save a data version from a Stata, R or Python script
description: Use the same commands every time a script writes a dataset, from the first run on.
---

Run `dvn init` once in the project folder if you haven't already. Start the script there. The examples use dvn's own staging area. With [`dvn git on`](/recipes/track-data-alongside-a-git-repository/), `dvn commit` takes all tracked files and Git stages the lock.

Keep `dvn add` and `dvn commit -m` in the script on every run. The first `add` starts tracking the file. Each later `add` stages the file as it is now, replacing any earlier copy in the index. If nothing changed, the log stays the same.

## Stata

Suppose the data in memory has one observation per firm and year. Make a file with one observation per firm.

```stata
keep gvkey
duplicates drop
save gvkey.dta, replace
shell dvn add gvkey.dta
shell dvn commit -m "Unique firms"
```

Run `save` after the last change. If you run `keep` or `drop` and go straight to `add`, dvn still sees the old file on disk. A new `save` can change the timestamp inside a Stata file even when the observations are the same.

## Python

Write the loans with a rate below 20 to a new file. With `check=True`, a failed command stops the script.

```python
import subprocess
import pandas as pd

loans = pd.read_csv("data/loans.csv")
path = "data/below20.csv"
loans[loans["rate"] < 20].to_csv(path, index=False)
subprocess.run(["dvn", "add", path], check=True)
subprocess.run(["dvn", "commit", "-m", "Keep rates below 20"], check=True)
```

## R

Here `stopifnot` checks the exit code of each command.

```r
loans <- read.csv("data/loans.csv")
path <- "data/since2022.csv"
write.csv(loans[loans$year >= 2022, ], path, row.names = FALSE)
stopifnot(system2("dvn", c("add", path)) == 0)
stopifnot(system2("dvn", c("commit", "-m", shQuote("Keep 2022 and later"))) == 0)
```

## Check the result

```sh
dvn status -sb
dvn log --oneline -n 3
```

`dvn status -sb` shows the branch and any files still to save. `??` marks a new file that dvn has yet to track. The log shows the latest versions on the current line of history. If nothing changed, `commit` says `unchanged` and the log stays the same.

If your script preserves file times, use `dvn status --exact` to read the bytes. In 0.6.1 and earlier, `add` could miss an edit that preserved both size and time. Use the [single-file commit below](#save-just-one-file) on those versions to read the saved file at commit time.

For example, after the first run of the Python and R scripts above, the log starts like this.

```text title="dvn answers"
adade9a71e88 (HEAD, main) Keep 2022 and later
1ff06c46566d Keep rates below 20
```

## Save just one file

A plain `commit -m` records everything staged. If you have other work in the project that you want to keep for later, name the file after `--`. Keep the `add` line so the same script works on the first run.

```stata
save gvkey.dta, replace
shell dvn add gvkey.dta
shell dvn commit -m "Unique firms" -- gvkey.dta
```

## Advanced branch check

After `dvn checkout` of an old version you may be on no branch. An ordinary commit still works there and warns you. To stop a script from committing there, check the branch first.

```stata
save gvkey.dta, replace
shell dvn symbolic-ref --short HEAD && dvn add gvkey.dta && dvn commit -m "Unique firms"
```

`symbolic-ref` prints the current branch. It accepts any named branch. On no branch it fails, so `&&` skips both `add` and `commit`. The file is still on disk and Stata can run the next line of the do-file.

In Python or R, put the check before the first dvn command.

```python
subprocess.run(["dvn", "symbolic-ref", "--short", "HEAD"], check=True)
```

```r
stopifnot(system2("dvn", c("symbolic-ref", "--short", "HEAD")) == 0)
```

With dvn 0.6.0, check the branch yourself with `dvn status -sb`. That release has no `symbolic-ref`. With [`dvn git on`](/recipes/track-data-alongside-a-git-repository/), Git keeps the branches, so use `git symbolic-ref --short HEAD`.

## If something goes wrong

**dvn warns about `untracked-files`.** As in Git, `dvn commit -am "Update"` takes changes and removals of all tracked files. A new name needs `dvn add` first.

**dvn warns about `detached-head`.** The commit belongs to no branch. Run `dvn switch -c study` to keep it. [Branches](/guide/branches/#look-at-an-old-version-without-a-branch) explains how to find it if you have since switched away.

**dvn says `not-a-repository`.** Start the script from the project folder, or change to that folder at the top of the script.

**dvn says `file-changed-during-read`.** Finish writing and close the file before running dvn.

## Related

- [Find which rows a cleaning script dropped](/recipes/find-rows-a-script-dropped/)
- [Stata, SAS, R, Python and Excel files](/guide/stata-sas-r-python/)
