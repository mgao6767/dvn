---
title: Rename a data file and keep its history
description: Give a data file a new name or move it to another folder, and tell dvn about it so that old and new versions stay within reach.
---

You renamed `data/loans.csv` to `data/mortgages.csv`. dvn knows files by their names, so it now misses the old one and does not know the new one.

1. Rename or move the file as you always do. Then look at what dvn sees.

   ```sh
   dvn status
   ```

   ```text title="dvn answers"
   on main
   not staged: 1 file
     missing  data/loans.csv
     To commit them: dvn add PATH and then dvn commit, or dvn commit -a
   untracked: 1
     data/mortgages.csv
   ```

2. Add the file under its new name, and stop tracking the old name.

   ```sh
   dvn add data/mortgages.csv
   dvn rm --cached -- data/loans.csv
   ```

3. Check before you save.

   ```sh
   dvn status
   ```

   ```text title="dvn answers"
   on main
   staged: 2 files
     removed  data/loans.csv
     added    data/mortgages.csv
   ```

4. Save a version, which is what `commit` does.

   ```sh
   dvn commit -m "Rename loans.csv to mortgages.csv"
   ```

   ```text title="dvn answers"
   committed dd6d66ce4fc6  1 added, 0 modified, 1 removed; 0 bytes stored  on main
   ```

   The rename cost no space. dvn keeps the same content only once, so `dvn add` stored nothing for the new name.

The earlier versions are still in the history under the old name. List them with the old name:

```sh
dvn log -- data/loans.csv
```

```text title="dvn answers"
commit dd6d66ce4fc6  2026-12-25T03:07:21Z  1 added, 0 modified, 1 removed  on: HEAD, main
  data: 629e75fa9a5e
    Rename loans.csv to mortgages.csv
commit 93dac0935d0c  2026-12-25T03:07:21Z  1 added, 0 modified, 0 removed
  data: 0d52bf03cd52
    Data as received
```

To compare a version under the old name with one under the new name, give each as a version, a colon and the file:

```sh
dvn diff HEAD~1:data/loans.csv HEAD:data/mortgages.csv
```

```text title="dvn answers"
identical: HEAD~1:data/loans.csv and HEAD:data/mortgages.csv
```

## Related

- [Stop tracking a data file](/recipes/stop-tracking-a-file/)
- [List every saved version of a data file](/recipes/list-versions-of-a-data-file/)
