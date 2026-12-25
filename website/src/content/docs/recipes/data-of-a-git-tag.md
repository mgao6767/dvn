---
title: Get the data that belongs to a Git tag or an old Git commit
description: Write the data files that belong to a Git tag, such as the version you submitted, into a folder or a new file, without changing your working files.
---

You marked the submitted code with a Git tag, `v1-submitted`. Now you need the data of that moment, and your working files have moved on. The project is [connected with dvn](/recipes/track-data-alongside-a-git-repository/).

`git:` and a tag, a branch or the ID of a Git commit stand for the data that belongs to it. A commit is a saved version, in Git as in dvn.

1. See how your present data differs from the data of the tag.

   ```sh
   dvn diff git:v1-submitted --limit 0
   ```

   ```text title="dvn answers"
   modified  data/loans.csv  rows: 1 added, 1 removed, 1 changed; columns: ltv added (329 -> 392 bytes)
     changed in: rate (1)
     line 1 was taken as the column names; values in columns that came or went are not compared
     0 of 3 changes shown. Next: --changes 1:3
   ```

2. Write all data files of the tag into a new folder. Each file keeps its name and folder, so `data/loans.csv` becomes `package/data/loans.csv`.

   ```sh
   dvn checkout git:v1-submitted --into package
   ```

   ```text title="dvn answers"
   wrote 2 files, 9,267 bytes to package
   ```

3. Or write one file to a new place.

   ```sh
   dvn checkout git:v1-submitted --output loans-submitted.csv -- data/loans.csv
   ```

   ```text title="dvn answers"
   wrote 329 bytes to loans-submitted.csv
   ```

Your working files stay as they are. Together with `git archive v1-submitted`, which packs the code of the tag, the folder is the code and the data of a submission.

`dvn log` names the branches and tags of Git beside the version that has their data:

```text title="dvn answers"
commit a491091c8be4  2026-12-25T03:07:00Z  0 added, 1 modified, 0 removed  git: main
  author: Sam Rivera <sam@example.org>  code: 1fa4b429249c  data: a8f8db9ddcf8
    Drop loan 1007, add loan 1013 and loan-to-value
commit 37d5b3a1e76e  2026-12-25T03:06:59Z  2 added, 0 modified, 0 removed  git: v1-submitted
  author: Sam Rivera <sam@example.org>  code: 84ca05f9b6dd  data: a03314ce0373
    Data for the first submission
```

## Related

- [Put the data of a paper into a folder for a replication package](/recipes/replication-package-folder/)
- [Compare the data of two Git branches](/recipes/compare-data-between-git-branches/)
- [dvn and Git](/developers/git/#git-revisions)
