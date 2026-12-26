---
title: Undo a change to a Stata .dta file
description: A do-file overwrote your Stata dataset with save, replace. Get back the last version you saved, exactly as it was.
---

A do-file ran `save, replace` at the wrong moment, and `data/patients.dta` now holds only a part of the observations. You saved a version with dvn before, and you want that one back.

This works in the same way for a CSV, SAS, SPSS, R, Parquet or Excel file.

1. Close the dataset in Stata. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and look at the damage.

   ```sh
   dvn diff HEAD --limit 0 -- data/patients.dta
   ```

   ```text title="dvn answers"
   modified  data/patients.dta  rows: 0 added, 6 removed, 0 changed; 8 -> 2 rows, 6 columns (4,627 -> 4,453 bytes)
     the file also differs outside its rows (labels, dates), which is not compared
     0 of 6 changes shown. Next: --changes 1:6
   ```

   Six of eight observations are gone.

2. Check `dvn status -s`. If you staged a copy you want to keep, stop here and [export the saved version](#if-you-are-not-sure) beside it. Otherwise, when you are sure you want to discard the edits on disk, restore the last commit. This leaves the staging area alone.

   ```sh
   dvn restore --source HEAD data/patients.dta
   ```

   ```text title="dvn answers"
   restored from f98fefc67332: 1 file changed
     modified  data/patients.dta
   ```

3. Check.

   ```sh
   dvn status --exact
   ```

   ```text title="dvn answers"
   on main
   clean: 1 file
   ```

   `clean` means that the file is the last saved version again.

:::caution
`restore` overwrites the working file. Save a copy first if there is anything in it you might need.
:::

## If you are not sure

Leave the present file alone and write the saved version to a new file beside it:

```sh
dvn checkout HEAD --output data/patients-saved.dta -- data/patients.dta
```

```text title="dvn answers"
wrote 4,627 bytes to data/patients-saved.dta
```

Open both in Stata and decide then.

## Related

- [Go back to last week's version of a dataset](/recipes/go-back-to-an-earlier-version/)
- [Recover a data file you deleted by accident](/recipes/recover-a-deleted-data-file/)
- [Go back to an earlier version](/guide/go-back/)
