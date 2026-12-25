---
title: Put the data of a paper into a folder for a replication package
description: Write every data file exactly as it was when you submitted into a new folder, ready for a replication package or a data editor.
---

The journal asks for the data behind the paper. Your working files have changed since the submission, but you named that version `submitted`. You want all files of that version in a folder of their own.

1. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and write the files of the version into a new folder.

   ```sh
   dvn checkout submitted --into package
   ```

   ```text title="dvn answers"
   wrote 2 files, 9,266 bytes to package
   ```

   Each file is written under its own name and folder. `data/loans.csv` of the submitted version is now `package/data/loans.csv`, and `data/survey.csv` is beside it.

2. Check that your working files were not touched.

   ```sh
   dvn status
   ```

   ```text title="dvn answers"
   on main
   clean: 2 files
   untracked: 1
     package/
   ```

   `untracked` says that dvn keeps no versions of the new folder.

3. If you want to see that the folder really holds the older data, compare one of its files with your present one.

   ```sh
   dvn diff --no-index package/data/loans.csv data/loans.csv --limit 0
   ```

   ```text title="dvn answers"
   modified  package/data/loans.csv -> data/loans.csv  rows: 1 added, 1 removed, 0 changed; columns: ltv added (328 -> 392 bytes)
     line 1 was taken as the column names; values in columns that came or went are not compared
     0 of 2 changes shown. Next: --changes 1:2
   ```

To write only some files, name them after `--`:

```sh
dvn checkout submitted --into package-loans -- data/loans.csv
```

If you did not name the version, give its ID from `dvn log` in place of `submitted`.

dvn writes the folder on your disk. Sending it to the journal or to a repository for research data is up to you.

## If something goes wrong

**dvn says `destination-exists`.** A file is already in that place, and dvn replaces no file. Nothing was written. Choose a folder name that is not in use.

## Related

- [Name the data version before you submit a paper](/recipes/name-a-version-before-submitting/)
- [Send a co-author exactly the version a table was made from](/recipes/record-which-data-a-table-used/)
- [Get the data that belongs to a Git tag or an old Git commit](/recipes/data-of-a-git-tag/)
