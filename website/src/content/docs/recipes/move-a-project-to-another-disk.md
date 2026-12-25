---
title: Move a project and its history to another folder or disk
description: Move or copy a project folder to a new place, a new disk or a new computer, and check that every saved version came along.
---

You get a new computer, or you want the project on another disk. The history has to come along.

The whole history is in the hidden folder `.dvn` inside your project folder. So there is nothing special to do: the history moves with the folder.

1. Make sure that no dvn command and no script is running in the project.

2. Move or copy the whole project folder with your file manager, as you would any folder. You can rename it too.

3. Open a terminal [in the new folder](/start/install/#go-to-your-folder) and check that everything arrived.

   ```sh
   dvn verify
   ```

   ```text title="dvn answers"
   verified: 2 commits, 2 versions of files, 2 chunks
   ```

   `verified` means that every saved version is there and intact. dvn calls a saved version a commit.

4. Check that the data files are the last saved versions.

   ```sh
   dvn status
   ```

   ```text title="dvn answers"
   clean: 1 file
   ```

On the new computer, [install dvn](/start/install/) first.

dvn does not copy the folder for you, and it is no backup program. To give the versions to somebody else instead of moving them, [send them in one file](/recipes/send-data-to-a-co-author/). Include the project folder, with the hidden folder `.dvn` in it, in the backup that you already make.

## If something goes wrong

**dvn says `not-a-repository` in the new place.** The hidden folder `.dvn` did not come along. Some copy programs leave out hidden folders. Copy the folder again with hidden files included.

:::note
Keep the project on a disk of your own computer. dvn has not been tested on network drives or in folders that Dropbox, OneDrive or similar programs keep in step.
:::

## Related

- [Check that stored data is not damaged](/recipes/check-stored-data-is-not-damaged/)
- [Keep your data safe](/guide/keep-it-safe/)
