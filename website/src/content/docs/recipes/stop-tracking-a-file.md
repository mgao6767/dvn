---
title: Stop tracking a data file
description: Take a file out of future versions without deleting it. The file stays on your disk, and its earlier versions stay in the history.
---

A file no longer belongs to the project, or you added one by mistake. You want dvn to leave it out from now on.

1. Tell dvn to stop tracking the file. `--cached` says that the file on your disk stays. Without it, `dvn rm` deletes the file as well.

   ```sh
   dvn rm --cached -- data/survey.csv
   ```

   ```text title="dvn answers"
   not tracking 1 file any more
     data/survey.csv
   ```

2. Save a version, which is what `commit` does. From this version on the file is not part of the history.

   ```sh
   dvn commit -m "Stop keeping the survey"
   ```

   ```text title="dvn answers"
   committed 8959b08eef24  0 added, 0 modified, 1 removed; 0 bytes stored  on main
   ```

3. Check.

   ```sh
   dvn status
   ```

   ```text title="dvn answers"
   on main
   clean: 1 file
   untracked: 1
     data/survey.csv
   ```

The file is still in your folder. dvn lists it as untracked and saves no version of it any more, so you can change or delete it.

If you want `dvn add data` to skip this file in future, put `data/survey.csv` on its own line in the project’s `.dvnignore`.

Its earlier versions are still in the history. Immediately after committing the removal, `HEAD~1` still has the file. Later, use `dvn log -- data/survey.csv` to pick a commit before the removal.

```sh
dvn checkout HEAD~1 --output survey-old.csv -- data/survey.csv
```

```text title="dvn answers"
wrote 8,938 bytes to survey-old.csv
```

To remove the earlier versions too, see [delete a participant's data from every saved version](/recipes/remove-a-participant-from-all-versions/).

## Related

- [Add a new data file to a project](/recipes/add-a-new-data-file/)
- [Rename a data file and keep its history](/recipes/rename-a-data-file/)
