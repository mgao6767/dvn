---
title: Delete a participant's data from every saved version
description: A participant withdraws consent, or a data licence ends. Remove the data from the file and from every earlier version in the history.
---

A participant asks you to delete their answers. Deleting the row from `data/survey.csv` is not enough: the earlier versions in the history still hold it.

1. Remove the row from the file with your usual tools. Then check that this is the only change.

   ```sh
   dvn diff
   ```

   ```text title="dvn answers"
   modified  data/survey.csv  rows: 0 added, 1 removed, 0 changed (8,938 -> 8,916 bytes)
     #  line  @@     id  age  region  income  trust
     1    43  ---  5042   49  East     21000      4
   ```

2. Save the file as it should stay. `commit` is the word dvn uses for saving a version.

   ```sh
   dvn commit -a -m "Without participant 5042"
   ```

   ```text title="dvn answers"
   committed 89e5bb6d107d  0 added, 1 modified, 0 removed; 2,753 bytes stored
   ```

3. Ask what would be taken out of the history. This changes nothing yet.

   ```sh
   dvn forget -- data/survey.csv
   ```

   ```text title="dvn answers"
   would forget: 2 versions of data/survey.csv, 17,876 bytes
   nothing is forgotten yet. The version that HEAD or a branch has stays, the others cannot come back.
     forget them for good: dvn forget --force -- data/survey.csv
   ```

4. Do it.

   ```sh
   dvn forget --force -- data/survey.csv
   ```

   ```text title="dvn answers"
   forgotten: 2 versions of data/survey.csv, 17,876 bytes
   freed: 3,722 bytes on the disk
   ```

The version that you just saved stays. All earlier versions of this file are gone for good. `dvn log` still lists them, so you can show what you had and when, but their content cannot come back:

```sh
dvn show HEAD~1:data/survey.csv
```

```text title="dvn answers"
error[forgotten]: data/survey.csv in HEAD~1 was forgotten with dvn forget, and its content is not in the history any more
```

To keep no version of a file at all, take it out of dvn first with `dvn rm --cached -- data/survey.csv` and `dvn commit -m "..."`, and then forget it.

:::caution
dvn removes the data from its own history. It cannot wipe the disk as special tools do, and it does not reach your backups, copies on other computers or files that you sent to co-authors. Check what your ethics approval or your data agreement asks for.
:::

## Related

- [Free disk space by forgetting old versions](/recipes/free-disk-space/)
- [Keep your data safe](/guide/keep-it-safe/#when-data-must-be-destroyed)
