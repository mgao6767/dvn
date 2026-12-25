---
title: Send a dataset and its history to a co-author in one file
description: Put every saved version of your data files into one file, send it, and let your co-author add the versions to their own history. No server and no shared drive needed.
---

Your co-author needs the data, and the earlier versions too. Sending the files one by one loses the history. A bundle is one file that holds versions with everything that belongs to them.

1. In the folder of your project, write the bundle.

   ```sh
   dvn bundle --output loans.dvnb
   ```

   ```text title="dvn answers"
   bundled: 2 versions, 2 files, 23,552 bytes in loans.dvnb
   ```

2. Send `loans.dvnb` as you send any file: by e-mail, on a stick, through a file transfer of your university.

3. Your co-author opens a terminal in the folder of their project and takes the versions. If they have no history there yet, they type `dvn init` first.

   ```sh
   dvn import loans.dvnb
   ```

   ```text title="dvn answers"
   imported: 2 versions, 2 files, 12,367 bytes from loans.dvnb
   the files of the newest come with: dvn checkout d164cd1ee257
   ```

   dvn reads every part of the bundle and checks it before it takes anything. A file that was damaged on the way is refused.

4. The versions are now in their history, but no data file was touched. The second line of the answer is the command that puts the files of the newest version in place.

   ```sh
   dvn checkout d164cd1ee257
   ```

   ```text title="dvn answers"
   restored from d164cd1ee257: 1 file changed
     added  loans.csv
   ```

5. `dvn log` shows the versions with who made them and when.

## Later: send only what is new

If your co-author has everything up to your last version but one, leave that out:

```sh
dvn bundle --since HEAD~1 --output new.dvnb
```

```text title="dvn answers"
bundled: 1 version, 1 file, 9,216 bytes in new.dvnb
```

The file holds what changed, not the whole data again. `HEAD~1` means the version before the last one. If your co-author lacks something that such a bundle builds on, `dvn import` takes nothing and says so. Then send a bundle of everything, as in step 1.

## Good to know

- A bundle holds the data in full, and it is not encrypted. Whoever gets the file can read the data.
- Each of you keeps your own history. Versions that arrive are added to it, and your own versions that come back from a co-author are not added twice.
- Versions that you removed for good with [`dvn forget`](/recipes/remove-a-participant-from-all-versions/) do not come back through a bundle.
- If you exchange data often, [a shared folder](/recipes/share-data-through-dropbox-or-onedrive/) saves you the sending.
