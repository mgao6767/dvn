---
title: Go back to an earlier version of a data file
description: Get an old version of a data file back, beside the present one or in its place, undo the last save, or recover a deleted file.
sidebar:
  label: Go back to an earlier version
---

First find the version. `dvn log` lists all of them, and with a file name only those that changed that file:

```sh
dvn log -- data/loans.csv
```

You can name a version by its place (`HEAD~1` is the one before the latest), by the first 8 characters of its ID, or by a [tag](/guide/papers/).

## Take it out beside the present file

This is the safe way, and usually what you want. Nothing you have is touched:

```sh
dvn checkout HEAD~1 --output data/loans-old.csv -- data/loans.csv
```

dvn doesn't write over a file that is already there. Choose another name if it says so.

You can also look at an old version without taking it out:

```sh
dvn show HEAD~1:data/loans.csv
```

## Put it back in place

```sh
dvn checkout HEAD~1 -- data/loans.csv
```

Now `data/loans.csv` is the earlier version. The later one is still in the history. If you want to go on from here, save it as a new version with `dvn commit -m "Back to the version before the merge"`.

If the present file has changes that you never saved, dvn stops:

```text title="dvn answers"
error[pending-changes]: data/loans.csv has changes that are not committed
  keep them:    dvn commit -a -m "..."
  destroy them: dvn checkout --force HEAD~1 -- data/loans.csv
```

:::caution
`--force` throws away what was not saved, and nobody can bring it back. This includes files that you added but never committed. If you are not sure, run the line after `keep them` first: one more version costs little. When you do use `--force`, name the file at the end, so that it can't touch the others.
:::

## Undo the last save

```sh
dvn revert HEAD
```

This makes a new version that is the same as the one before the last. The undone version stays in the history, so you can undo this as well.

## You deleted a file by accident

If you saved it before, `dvn status` says `missing`. Get it back with:

```sh
dvn checkout --force HEAD -- data/loans.csv
```

Here `--force` is right, because there is nothing left to lose.
