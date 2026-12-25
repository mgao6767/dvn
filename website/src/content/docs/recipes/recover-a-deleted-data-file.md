---
title: Recover a data file you deleted by accident
description: Bring back a data file that was deleted or moved away, as it was in the last version you saved with rdv.
---

`data/loans.csv` is gone. You deleted it, or a script did. If you saved a version of it with rdv before, it comes back with one command.

1. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and ask what rdv sees.

   ```sh
   rdv status
   ```

   ```text title="rdv answers"
   pending: 1 of 1 file
     missing  data/loans.csv
   ```

   `missing` means that the file is in the history and not on the disk.

2. Bring it back. `HEAD` is the name of the last saved version.

   ```sh
   rdv checkout --force HEAD -- data/loans.csv
   ```

   ```text title="rdv answers"
   restored from cccdaae81075: 1 file changed
     added  data/loans.csv
   ```

3. Check.

   ```sh
   rdv status
   ```

   ```text title="rdv answers"
   clean: 1 file
   ```

`--force` is right here, because there is no file left that could be lost. Without it, rdv stops and offers both ways on:

```text title="rdv answers"
error[pending-changes]: data/loans.csv is tracked, and it is missing
  put it back:  rdv checkout --force HEAD -- data/loans.csv
  leave it out: rdv rm --cached -- data/loans.csv
```

The second line is for a file that you deleted on purpose. [Stop tracking a data file](/recipes/stop-tracking-a-file/) explains it.

You get the file as it was when you last saved a version. Changes that you made after that and never saved are lost.

## Related

- [Undo a change to a Stata .dta file](/recipes/undo-a-change-to-a-stata-dta-file/)
- [Restore data files after git clean deleted them](/recipes/restore-data-after-git-clean/)
- [Keep your data safe](/guide/keep-it-safe/)
