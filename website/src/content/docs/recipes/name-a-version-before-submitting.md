---
title: Name the data version before you submit a paper
description: Give the data behind a submission a name such as submitted, so that you find exactly this version again when the referee report arrives.
---

You are about to submit. In a year, a referee will ask about a number, and by then the data will have moved on. Give today's version a name now.

1. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and run `dvn status -sb`. A tag names a saved version. Add every file you used, including any new outputs. Here `data/loans.csv` is the only one.

   ```sh
   dvn add data/loans.csv
   dvn commit -m "Data for the first submission"
   ```

   ```text title="commit answers"
   committed 650736f39593  0 added, 1 modified, 0 removed; 0 bytes stored  on main
   ```

   If dvn answers `unchanged`, you can tag the existing commit. Check `dvn status -s` for files you may have missed.

2. Give this version a name. dvn calls such a name a tag.

   ```sh
   dvn tag submitted
   ```

   ```text title="dvn answers"
   tagged 650736f39593 as submitted
   ```

3. List your names at any time.

   ```sh
   dvn tag
   ```

   ```text title="dvn answers"
   submitted  650736f39593  2026-12-25T03:07:18Z  Data for the first submission
   ```

A tag never moves. Whatever you do to the data later, `submitted` stays this version. You can use the name wherever dvn asks for a version, for example to see what changed since:

```sh
dvn diff submitted --limit 0
```

```text title="dvn answers"
modified  data/loans.csv  rows: 1 added, 1 removed, 0 changed; columns: ltv added (328 -> 392 bytes)
  line 1 was taken as the column names; values in columns that came or went are not compared
  0 of 2 changes shown. Next: --changes 1:2
```

## Name an earlier version

Give the version after the name. `HEAD~2` is the version two before the latest. The first 8 characters of an ID from `dvn log` work too.

```sh
dvn tag first-delivery HEAD~2
```

```text title="dvn answers"
tagged 6a280fd43750 as first-delivery
```

## If something goes wrong

**dvn says `tag-exists`.** The name is taken, and a tag is never moved. Choose another name, such as `resubmitted`. Keeping the original name lets you compare both submissions later.

**dvn says that the name cannot be a tag.** A name has letters, digits, dots, underscores and hyphens, and no spaces. Write `first-submission`, not `first submission`.

## Related

- [See how the data changed since you submitted the paper](/recipes/see-changes-since-submission/)
- [Put the data of a paper into a folder for a replication package](/recipes/replication-package-folder/)
- [Data behind a paper](/guide/papers/)
