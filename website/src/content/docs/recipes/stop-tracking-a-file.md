---
title: Stop tracking a data file
description: Take a file out of future versions without deleting it. The file stays on your disk, and its earlier versions stay in the history.
---

A file no longer belongs to the project, or you added one by mistake. You want rdv to leave it out from now on.

1. Tell rdv to stop tracking the file. `--cached` is required. It says that the file on your disk stays, and rdv never deletes working files.

   ```sh
   rdv rm --cached -- data/survey.csv
   ```

   ```text title="rdv answers"
   not tracking 1 file any more
     data/survey.csv
   ```

2. Save a version, which is what `commit` does. From this version on the file is not part of the history.

   ```sh
   rdv commit -m "Stop keeping the survey"
   ```

   ```text title="rdv answers"
   committed 8959b08eef24  0 added, 0 modified, 1 removed; 0 bytes stored
   ```

3. Check.

   ```sh
   rdv status
   ```

   ```text title="rdv answers"
   clean: 1 file
   ```

The file is still in your folder. rdv does not look at it any more, so you can change or delete it.

Its earlier versions are still in the history, and you can get them back:

```sh
rdv checkout HEAD~1 --output survey-old.csv -- data/survey.csv
```

```text title="rdv answers"
wrote 8,938 bytes to survey-old.csv
```

To remove the earlier versions too, see [delete a participant's data from every saved version](/recipes/remove-a-participant-from-all-versions/).

## Related

- [Add a new data file to a project](/recipes/add-a-new-data-file/)
- [Rename a data file and keep its history](/recipes/rename-a-data-file/)
