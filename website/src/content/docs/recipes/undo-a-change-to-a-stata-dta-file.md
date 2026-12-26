---
title: Undo a change to a Stata .dta file
description: A do-file overwrote your Stata dataset with save, replace. Get back the last version you saved, exactly as it was.
---

A do-file ran `save, replace` at the wrong moment, and `data/patients.dta` now holds only a part of the observations. You saved a version with dvn before, and you want that one back.

This works in the same way for a CSV, SAS, SPSS, R, Parquet or Excel file.

1. Close the dataset in Stata. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and look at the damage.

   ```sh
   dvn diff --limit 0
   ```

   ```text title="dvn answers"
   modified  data/patients.dta  rows: 0 added, 6 removed, 0 changed; 8 -> 2 rows, 6 columns (4,627 -> 4,453 bytes)
     the file also differs outside its rows (labels, dates), which is not compared
     0 of 6 changes shown. Next: --changes 1:6
   ```

   Six of eight observations are gone.

2. Ask for the last saved version. `HEAD` is the name of the latest one.

   ```sh
   dvn checkout HEAD -- data/patients.dta
   ```

   ```text title="dvn answers"
   error[pending-changes]: data/patients.dta has changes that are not committed
     keep them:    dvn commit -a -m "..."
     destroy them: dvn checkout --force HEAD -- data/patients.dta
   ```

   dvn stops, because the file on the disk has changes that were never saved, and going back would destroy them. It offers two ways on. `commit` would save the present file as a version of its own.

3. You are sure that the present file is the broken one, so take the second way.

   ```sh
   dvn checkout --force HEAD -- data/patients.dta
   ```

   ```text title="dvn answers"
   restored from f98fefc67332: 1 file changed
     modified  data/patients.dta
   ```

4. Check.

   ```sh
   dvn status
   ```

   ```text title="dvn answers"
   on main
   clean: 1 file
   ```

   `clean` means that the file is the last saved version again.

:::caution
`--force` throws away the present state of the file, and nobody can bring it back. Name the file at the end, so that no other file is touched.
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
