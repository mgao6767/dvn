---
title: Go back to an earlier version of a data file
description: Get an old version of a data file back, beside the present one or in its place, undo the last save, or recover a deleted file.
sidebar:
  label: Go back to an earlier version
---

Find the commits that changed the file on your current line of history.

```sh
dvn log -- data/loans.csv
```

Choose the commit you want from that list. Use its ID in the commands below in place of `HEAD~1`, or use a [tag](/guide/papers/). `HEAD~1` goes back one commit in the whole project. If that commit changed another file, the loans may be the same in both versions.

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

This puts the earlier file back and stages it. The branch stays where it was. Review `dvn diff --staged`. To record just this file as a new version, run `dvn commit -m "Restore the earlier loans" -- data/loans.csv`.

If the present file has changes that you never saved, dvn stops:

```text title="dvn answers"
error[pending-changes]: data/loans.csv has changes that are not committed
  keep them:    dvn commit -a -m "..."
  destroy them: dvn checkout --force HEAD~1 -- data/loans.csv
```

:::caution
`--force` can discard both staged and unstaged work. If you save the current file before trying again, `HEAD~1` will refer to a different commit. Use the ID you chose above.
:::

## Undo the last save

```sh
dvn revert HEAD
```

This makes a new version that is the same as the one before the last. The undone version stays in the history, so you can undo this as well.

## You deleted a file by accident

If `dvn status` says `missing` under `not staged`, restore the file from the staging area.

```sh
dvn restore data/loans.csv
```

This brings back the last copy you staged, or the latest committed copy if you staged nothing. See [recover a deleted data file](/recipes/recover-a-deleted-data-file/) if you have already staged or committed the deletion.
