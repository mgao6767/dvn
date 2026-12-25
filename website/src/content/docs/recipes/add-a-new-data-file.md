---
title: Add a new data file to a project
description: Tell rdv about a new data file in a folder it already looks after, so that the file gets a version history too.
---

Your project already has a history, and you put a new file, `data/survey.csv`, into the folder. rdv does not notice it by itself.

1. Ask for the state of the project. The new file is not counted.

   ```sh
   rdv status
   ```

   ```text title="rdv answers"
   clean: 1 file
   ```

2. Add the file.

   ```sh
   rdv add data/survey.csv
   ```

   ```text title="rdv answers"
   tracking 1 file
     data/survey.csv
   ```

   You can also name the folder again. `rdv add data` adds every file in `data` that is not in the history yet.

3. Save a version, which is what `commit` does. The file is in the history from this version on.

   ```sh
   rdv commit -m "Add the survey answers"
   ```

   ```text title="rdv answers"
   committed 6a6c59432556  1 added, 0 modified, 0 removed; 2,759 bytes stored
   ```

Between step 2 and step 3, `rdv status` lists the file as `added`.

## If something goes wrong

**A file still does not show up in `rdv status`.** `rdv status` speaks only about files that you have added. Run `rdv add` with the name of the file.

## Related

- [Stop tracking a data file](/recipes/stop-tracking-a-file/)
- [Rename a data file and keep its history](/recipes/rename-a-data-file/)
- [All commands](/help/commands/)
