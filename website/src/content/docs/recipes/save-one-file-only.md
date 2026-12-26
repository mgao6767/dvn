---
title: Save a new version of one file and leave the others
description: Save a version of a single data file while other files in the project still have unfinished changes.
---

Two files in your project have changed. The loans are ready, but you are still working on the survey. You want to save a version of the loans only.

For a new file, [add it first](/guide/staging/#a-file-under-a-new-name). Here dvn already tracks both files.

1. See what has changed.

   ```sh
   dvn status
   ```

   ```text title="dvn answers"
   on main
   not staged: 2 files
     modified  data/loans.csv
     modified  data/survey.csv
     To commit them: dvn add PATH and then dvn commit, or dvn commit -a
   ```

2. Save a version of one file. `commit` saves a version, and the file names after `--` say which files it takes.

   ```sh
   dvn commit -m "Correct the rate of loan 1004" -- data/loans.csv
   ```

   ```text title="dvn answers"
   committed ab26d6bc29cb  0 added, 1 modified, 0 removed; 194 bytes stored  on main
   ```

3. Check that the other file is still waiting.

   ```sh
   dvn status
   ```

   ```text title="dvn answers"
   on main
   not staged: 1 file
     modified  data/survey.csv
     To commit them: dvn add PATH and then dvn commit, or dvn commit -a
   ```

The survey keeps its changes. They go into a later version, when you run `dvn commit -a` or name the survey.

Write the options first, then `--`, then the file names.

## Related

- [Check whether a data file changed since you last saved it](/recipes/check-whether-data-changed/)
- [List every saved version of a data file](/recipes/list-versions-of-a-data-file/)
