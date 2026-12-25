---
title: Restore data files after git clean deleted them
description: git clean -x removed your data files, because Git ignores them. Bring back every file as you last saved it with dvn.
---

You ran `git clean -fdx` to tidy up a Git project, and the folder `data` is gone. Git deletes everything that it ignores, and in a project [connected with dvn](/recipes/track-data-alongside-a-git-repository/) that includes the data files.

The history of dvn is still there.

1. Open a terminal in the folder of the project and see what is missing.

   ```sh
   dvn status
   ```

   ```text title="dvn answers"
   pending: 2 of 2 files
     missing  data/loans.csv
     missing  data/survey.csv
   ```

2. Bring the files back.

   ```sh
   dvn checkout --lock
   ```

   ```text title="dvn answers"
   restored from dvn.lock: 2 files changed
     added  data/loans.csv
     added  data/survey.csv
   ```

3. Check.

   ```sh
   dvn status
   ```

   ```text title="dvn answers"
   clean: 2 files
   ```

Every file is back as it was in the version that you last saved with `dvn commit`.

:::caution
Changes that you had not saved with `dvn commit` are lost. Save a version before you clean. Never run `git clean -ff`, with the `f` given twice: it deletes the history of dvn as well.
:::

## Related

- [Recover a data file you deleted by accident](/recipes/recover-a-deleted-data-file/)
- [Keep your data safe](/guide/keep-it-safe/)
- [dvn and Git](/developers/git/#what-dvn-git-on-sets-up)
