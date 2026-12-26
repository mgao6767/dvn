---
title: Check that stored data is not damaged
description: Let dvn read every saved version of your data files and confirm that each one is intact, for example after copying a project to a new disk.
---

You copied a project to a new computer, restored it from a backup, or the disk gave an error. You want to know whether every saved version can still be read.

1. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and run:

   ```sh
   dvn fsck
   ```

   ```text title="dvn answers"
   verified: 2 commits, 2 versions of files, 2 chunks
   ```

   dvn read every stored version and compared it with the checksum it made when you saved it. `verified` means that all of them are intact. In this answer, each `commit` is one saved version.

2. To check your working files as well, let dvn read each of them and compare it with the last saved version.

   ```sh
   dvn status --exact
   ```

   ```text title="dvn answers"
   on main
   clean: 1 file
   ```

   `clean` means that every file on the disk is exactly the last saved version.

In a large project `dvn fsck` takes a while, because it reads everything.

## If something goes wrong

**dvn says `damaged-data`.** The disk no longer holds what dvn wrote to it. dvn never gives you wrong data in place of the right data. `dvn fsck` names what is affected. Get the project folder from your backup.

dvn is no backup: the history is on the same disk as your files. Include the project folder, with the hidden folder `.dvn` in it, in the backup you already make.

## Related

- [Move a project and its history to another folder or disk](/recipes/move-a-project-to-another-disk/)
- [Keep your data safe](/guide/keep-it-safe/)
