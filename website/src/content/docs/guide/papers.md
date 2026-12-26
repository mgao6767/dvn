---
title: Keep track of the data behind a paper
description: Name the data version you submitted, answer the referee a year later, build a replication package, and show which data a result came from.
sidebar:
  label: Data behind a paper
---

## On the day you submit

A tag names a commit. It cannot save changes that are still on disk. In the project folder, check `dvn status -sb`. Add each file you used, including any new output. Here the paper uses one file.

```sh
dvn add data/loans.csv
dvn diff --staged
dvn commit -m "Data for the first submission"
dvn tag submitted
```

If `commit` says `unchanged` and the files you need are already saved, tag the existing commit. Use `dvn tag` to check it. Later commits leave `submitted` in place.

## When the referee report arrives

A year later the data has moved on. See how it differs from what you submitted:

```sh
dvn diff submitted --limit 0
```

Take the submitted version out, to run the old code on the old data:

```sh
dvn checkout submitted --output data/loans-submitted.csv -- data/loans.csv
```

When you resubmit, save the revised file before giving the new version a name. Leave the copy you exported above out of the commit.

```sh
dvn add data/loans.csv
dvn commit -m "Data for the resubmission"
dvn tag resubmitted
dvn diff submitted resubmitted
```

`dvn tag` alone lists all names.

## A folder for the replication package

Journals ask for the data behind the paper. This writes every data file of the submitted version into a new folder, each under its own name and folder:

```sh
dvn checkout submitted --into package
```

Your working files stay as they are, and no file in `package` is replaced. If your code is in Git, name the data by the Git tag instead: `dvn checkout git:v1-submitted --into package`.

## Notes that help later

The note after `-m` is what you will search for in a year. Write what you did to the data and why:

| Hard to use later | Better |
|---|---|
| `update` | `Add 2024 from the new delivery` |
| `fix` | `Drop 12 duplicate firm-years` |
| `final` | `Winsorise returns at 1% and 99%` |

Save after each step that you may want to come back to. A new version of a large table usually takes much less space than another copy of it.

## Which data gave this result

Check `dvn status -sb` before running the analysis. Save the files it will read. Run `dvn log -n 1` and record the ID after `data:` in the analysis log or table notes. The ID after `commit` names the history entry. The data ID identifies the files themselves.

If you keep your code in Git, dvn can do this for you: every Git commit then names its data. See [work with co-authors](/guide/coauthors/).
