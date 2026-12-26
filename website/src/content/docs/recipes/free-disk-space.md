---
title: Free disk space by forgetting old versions
description: See how much space the history of a large data file takes, and remove its old versions for good when you no longer need them.
---

The hidden folder `.dvn` in your project has grown, and you want space back. Old versions of a file that changed completely each time are the usual reason: each of them costs about as much as the file.

Start with a preview. Tidying up and deleting saved data do different things.

## Tidy up unused storage

```sh
dvn gc --dry-run
```

```text title="dvn answers"
removable: 223 bytes in 1 file; 352 bytes by rewriting packs, 2 fewer packs
```

The preview changes nothing. Before running `dvn gc`, check `dvn reflog`. Old entries can expire, and commits that no branch, tag or remaining entry reaches can disappear. To keep one, give it a name with `dvn branch keep ID`. Then run `dvn gc` to reclaim unused space.

## Forget the old versions of one file

1. Ask what would go. This changes nothing.

   ```sh
   dvn forget -- data/payments.csv
   ```

   ```text title="dvn answers"
   would forget: 2 versions of data/payments.csv, 10,629,502 bytes
   nothing is forgotten yet. HEAD, local branches, the index and dvn.lock keep their copies.
     forget them for good: dvn forget --force -- data/payments.csv
   ```

2. Read the preview. The current commit, local branch tips, staged files and `dvn.lock` can keep versions. A tag or a stash alone gives no protection. Check `dvn stash list` and other paths with the same contents. Only continue if you can lose those copies too.

   ```sh
   dvn forget --force -- data/payments.csv
   ```

   ```text title="dvn answers"
   forgotten: 2 versions of data/payments.csv, 10,629,502 bytes
   freed: 2,622,344 bytes on the disk
   ```

In this example two earlier versions were removed. Your working file stays as it was. The last line tells you how much space you got back.

`dvn log` still lists every version with its note, so you can see what you had and when. `commit` is the word dvn uses for a saved version:

```text title="dvn answers"
commit 29f878c36252  2026-12-25T03:07:23Z  0 added, 1 modified, 0 removed  on: HEAD, main
  data: 14cae61c4fae
    Payments, third delivery
commit 287fedf6b8ce  2026-12-25T03:07:22Z  0 added, 1 modified, 0 removed
  data: ffad504170f4
    Payments, second delivery
commit 519215f5d611  2026-12-25T03:07:22Z  1 added, 0 modified, 0 removed
  data: 7416eb19ddb7
    Payments, first delivery
```

Asking for the content of a forgotten version gives an error:

```sh
dvn checkout HEAD~1 --output old.csv -- data/payments.csv
```

```text title="dvn answers"
error[forgotten]: data/payments.csv in HEAD~1 was forgotten with dvn forget, and its content is not in the history any more
```

:::caution
`dvn forget --force` cannot be undone. You cannot pick individual versions.
:::

## Use less space from the start

A new version of a CSV, Stata, uncompressed SAS or uncompressed R file usually takes only what changed. Compressed files, such as Parquet and Excel workbooks, take about a full copy each time. [Which format to keep](/guide/stata-sas-r-python/#which-format-to-keep) has the table.

## Related

- [Delete a participant's data from every saved version](/recipes/remove-a-participant-from-all-versions/)
- [Stop tracking a data file](/recipes/stop-tracking-a-file/)
- [Keep your data safe](/guide/keep-it-safe/)
