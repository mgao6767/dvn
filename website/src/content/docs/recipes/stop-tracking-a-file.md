---
title: Stop tracking a data file
description: Take a file out of future versions without deleting it. The file stays on your disk, and its earlier versions stay in the history.
---

A file no longer belongs to the project, or you added one by mistake. You want dvn to leave it out from now on.

If you edited or deleted the file after `dvn add`, check [what you staged](#if-you-edited-the-file-again) first.

1. Tell dvn to stop tracking the file. `--cached` says that the file on your disk stays. Without it, `dvn rm` deletes the file as well.

   ```sh
   dvn rm --cached -- data/survey.csv
   ```

   ```text title="dvn answers"
   not tracking 1 file any more
     data/survey.csv
   ```

2. If you added the file by mistake and never committed it, you are done. Otherwise commit the removal. Earlier commits still have the file.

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

## If you edited the file again

Suppose you staged Monday's survey and then saved Tuesday's survey under the same name. Only the index might still have Monday's survey. Check both changes before you stop tracking the file.

```sh
dvn diff --staged -- data/survey.csv
dvn diff -- data/survey.csv
```

The first command compares the staged survey with the last commit. The second compares your working file with the staged survey.

To keep Monday's survey in the history, check `dvn status` and commit what is staged. This saves **all** staged changes. Leave out `-a` so that Tuesday's survey stays on disk and out of this commit.

```sh
dvn commit -m "Keep Monday's survey"
```

Now follow the steps above. In dvn 0.6.1 and earlier, `rm --cached` could discard the staged survey without warning.

## Related

- [Add a new data file to a project](/recipes/add-a-new-data-file/)
- [Rename a data file and keep its history](/recipes/rename-a-data-file/)
