---
title: Keep track of the data behind a paper
description: Name the data version you submitted, answer the referee a year later, build a replication package, and show which data a result came from.
sidebar:
  label: Data behind a paper
---

## On the day you submit

Save the data, and give this version a name:

```sh
dvn commit -a -m "Data for the first submission"
dvn tag submitted
```

A tag never moves. Whatever happens to the data later, `submitted` stays this version.

## When the referee report arrives

A year later the data has moved on. See how it differs from what you submitted:

```sh
dvn diff submitted --limit 0
```

Take the submitted version out, to run the old code on the old data:

```sh
dvn checkout submitted --output data/loans-submitted.csv -- data/loans.csv
```

When you resubmit, add the next name, and you can compare the two rounds at any time:

```sh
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

Write the ID of the version into the log of your analysis or into the notes of the table. `dvn log --limit 1` shows it. The ID covers every byte of every file in that version, so two people who have the same ID have the same data.

If you keep your code in Git, dvn can do this for you: every Git commit then names its data. See [work with co-authors](/guide/coauthors/).
