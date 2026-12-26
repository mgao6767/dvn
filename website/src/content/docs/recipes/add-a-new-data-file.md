---
title: Add a new data file to a project
description: Tell dvn about a new data file in a folder it already looks after, so that the file gets a version history too.
---

Your project already has a history, and you put a new file, `data/survey.csv`, into the folder. dvn sees it, but no version takes it until you add it.

1. Ask for the state of the project. The new file is listed as untracked.

   ```sh
   dvn status
   ```

   ```text title="dvn answers"
   on main
   clean: 1 file
   untracked: 1
     data/survey.csv
   ```

2. Add the file.

   ```sh
   dvn add data/survey.csv
   ```

   ```text title="dvn answers"
   staged 1 file; 2,759 bytes stored
     added  data/survey.csv
   ```

   You can also name the folder again. `dvn add data` takes every file in `data` that is new or has changed.

3. Save a version, which is what `commit` does. The file is in the history from this version on.

   ```sh
   dvn commit -m "Add the survey answers"
   ```

   ```text title="dvn answers"
   committed 6a6c59432556  1 added, 0 modified, 0 removed; 0 bytes stored  on main
   ```

Between step 2 and step 3, `dvn status` lists the file as `added`, under `staged`.

## If something goes wrong

**A file does not show up in `dvn status`.** If the folder itself is untracked, `dvn status` lists the folder once. Try `dvn add data/survey.csv`. If dvn says the file is ignored, check `.dvnignore`. `dvn add -f` with the name of the file adds it all the same.

## Related

- [Stop tracking a data file](/recipes/stop-tracking-a-file/)
- [Rename a data file and keep its history](/recipes/rename-a-data-file/)
- [All commands](/help/commands/)
