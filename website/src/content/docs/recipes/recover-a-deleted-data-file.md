---
title: Recover a data file you deleted by accident
description: Bring back a data file that was deleted or moved away, as it was in the last version you saved with dvn.
---

`data/loans.csv` is gone. You deleted it, or a script did. First check whether dvn has already recorded the deletion.

1. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and ask what dvn sees.

   ```sh
   dvn status
   ```

   ```text title="dvn answers"
   on main
   not staged: 1 file
     missing  data/loans.csv
     To commit them: dvn add PATH and then dvn commit, or dvn commit -a
   ```

   Here the file is missing on disk and its deletion is not staged. If you see `removed` under `staged`, see below.

2. Restore the last copy you staged, or the last committed copy if you staged nothing.

   ```sh
   dvn restore data/loans.csv
   ```

   ```text title="dvn answers"
   restored from the index: 1 file changed
     added  data/loans.csv
   ```

3. Check.

   ```sh
   dvn status
   ```

   ```text title="dvn answers"
   on main
   clean: 1 file
   ```

If you staged edits before losing the file, those edits are still staged. Changes that were only on disk are lost.

## If you already staged the removal

If the file is still missing, undo the staged removal first, then restore the file.

```sh
dvn restore --staged data/loans.csv
dvn restore data/loans.csv
```

## If you already committed the removal

Run `dvn log -- data/loans.csv` and pick the last commit that still had the file. Use its ID to [bring back the earlier version](/recipes/go-back-to-an-earlier-version/).

With `dvn git on`, follow [restore the files named by the Git lock](/recipes/restore-data-after-git-clean/).

## Related

- [Undo a change to a Stata .dta file](/recipes/undo-a-change-to-a-stata-dta-file/)
- [Restore data files after git clean deleted them](/recipes/restore-data-after-git-clean/)
- [Keep your data safe](/guide/keep-it-safe/)
