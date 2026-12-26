---
title: Undo the last saved version of your data
description: Take back the last version you saved, so that all data files are as they were one version earlier. Nothing is lost from the history.
---

You saved a version and then found out that it was a mistake. You want every file as it was in the version before.

1. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and look at the history.

   ```sh
   dvn log
   ```

   ```text title="dvn answers"
   commit a1b135d00f7e  2026-12-25T03:07:17Z  0 added, 1 modified, 0 removed  on: HEAD, main
     data: 23e195d96a2d
       Drop loan 1007, add loan 1013 and loan-to-value
   commit f0de046fed6b  2026-12-25T03:07:17Z  1 added, 0 modified, 0 removed
     data: 0d52bf03cd52
       Data as received
   ```

   Each `commit` is one saved version. The one at the top is the mistake.

2. Undo it.

   ```sh
   dvn revert HEAD
   ```

   ```text title="dvn answers"
   reverted to f0de046fed6b with the new commit 409a0547e207: 1 file changed
     modified  data/loans.csv
   ```

   Your files are now as they were one version earlier.

3. Look at the history again.

   ```sh
   dvn log
   ```

   ```text title="dvn answers"
   commit 409a0547e207  2026-12-25T03:07:17Z  0 added, 1 modified, 0 removed  on: HEAD, main
     data: 0d52bf03cd52
       Revert a1b135d00f7ee4638a3f8bf2cc9edc616b0c228cf2c1c3c3dd058f352370bbf3
   commit a1b135d00f7e  2026-12-25T03:07:17Z  0 added, 1 modified, 0 removed
     data: 23e195d96a2d
       Drop loan 1007, add loan 1013 and loan-to-value
   commit f0de046fed6b  2026-12-25T03:07:17Z  1 added, 0 modified, 0 removed
     data: 0d52bf03cd52
       Data as received
   ```

dvn did not delete the mistaken version. It made a new version on top that is the same as the one before the mistake. So you can undo the undoing as well: run `dvn revert HEAD` once more.

`dvn revert` and the ID of an older version undo that version, if no later version changed the same file. Otherwise see [go back to last week's version](/recipes/go-back-to-an-earlier-version/).

## If something goes wrong

**dvn says `pending-changes`.**

```text title="dvn answers"
error[pending-changes]: data/loans.csv has changes that are not committed
  keep them: dvn commit -a -m "..."
```

A file has edits that the undo would overwrite. To put those edits aside, run `dvn stash`. If dvn confirms that it saved them, run `dvn revert HEAD` and then `dvn stash apply`. If the edits conflict with the undo, the stash still holds them. Check `dvn status` before you drop it.

If you made another commit to keep your edits, `HEAD` now means that new commit. Find the mistaken commit in `dvn log` and use `dvn revert ID` with its ID.

## Related

- [Undo a change to a Stata .dta file](/recipes/undo-a-change-to-a-stata-dta-file/), for changes that were never saved
- [Go back to an earlier version](/guide/go-back/)
