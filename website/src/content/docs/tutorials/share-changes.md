---
title: Review a co-author's change before taking it
description: Play both co-authors on one computer. Send a correction, inspect it from the other folder and decide when to update your copy.
sidebar:
  label: 1. Review a change
prev:
  link: /tutorials/
  label: Choose a tutorial
---

Ann has corrected an interest rate. Bob wants to see which loans changed before he updates his copy. You can try both sides in one terminal without Git, a server or a second person.

## Give Ann a place to work

[Install dvn](/start/install/). Make an empty folder called `loan-team` outside any other project. [Open a terminal there](/start/install/#go-to-your-folder). Run each line in order.

```sh
dvn init --bare shared.dvn
dvn clone shared.dvn ann
cd ann
```

`shared.dvn` holds the history both authors will use. A **bare** repository has no working files to edit. `clone` gives Ann her own folder to work in. `cd ann` takes you into it.

Download <a href="/samples/loans.csv" download>loans.csv</a> into **`loan-team/ann`**. Save Ann's first version and send it to the shared folder.

```sh
dvn add loans.csv
dvn commit -m "Loans as received"
dvn push
```

## Give Bob the same starting file

`cd ..` takes you up one folder. Make Bob's copy there, then go back to Ann's folder.

```sh
cd ..
dvn clone shared.dvn bob
cd ann
```

There should now be a `loans.csv` in both `ann` and `bob`. Each copy has a rate of 49.8 for loan 1004.

## Send Ann's correction

In a plain text editor, open **`ann/loans.csv`**. Change `49.8` to `4.98` for loan 1004. Save and close the file.

```sh
dvn add loans.csv
dvn commit -m "Correct the rate on loan 1004"
dvn push
```

## Read the change as Bob

Move across to Bob's folder. `fetch` brings in the new history and leaves Bob's working file alone.

```sh
cd ../bob
dvn fetch
dvn diff HEAD origin/main --key loan
```

`HEAD` is Bob's current version. `origin` is the name dvn gave the shared repository. `origin/main` is the version of its main branch that Bob just fetched.

```text title="dvn answers"
modified  loans.csv  rows: 0 added, 0 removed, 1 changed; 8 rows, 5 columns (228 -> 228 bytes)
  changed in: rate (1)
  #  line  @@   loan  state  year  amount  rate
  1     5  ->   1004  NJ     2022  320000  49.8->4.98
```

Check `bob/loans.csv`. You should still see **49.8**. Close the file without saving.

## Take the correction

```sh
dvn pull
```

You may see `up to date: nothing new at origin` followed by `moved main forward`. The earlier `fetch` already brought in the history. `pull` now puts the correction in Bob's file. Open it again and check for **4.98**.

Leave the terminal in `loan-team/bob`. Next, [both authors change the same file](/tutorials/merge-corrections/) before either sees the other's work.
