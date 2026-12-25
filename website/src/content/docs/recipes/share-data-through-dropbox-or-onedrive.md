---
title: Share data versions through a Dropbox, OneDrive or network folder
description: Use a folder in Dropbox, OneDrive or on a shared drive to exchange versions of data files with co-authors. Two commands, no server, and safe when two people send at once.
---

You and your co-authors all reach one folder: in Dropbox, in OneDrive, or on a drive of your university. dvn can use it to pass versions between your computers.

Keep your project itself on your own disk, outside Dropbox and OneDrive. Only the folder for the exchange goes there.

1. In the folder of your project, give the shared folder a name. Here the name is `shared`. dvn makes the folder if it is not there.

   ```sh
   dvn remote add shared D:\Dropbox\loans-data
   ```

   ```text title="dvn answers"
   added: shared at D:\Dropbox\loans-data
   The folder will hold the data in full and not encrypted: whoever can read it can read the data.
   ```

2. Send the versions that you saved.

   ```sh
   dvn push
   ```

   ```text title="dvn answers"
   pushed: 3 versions, 3 files, 13,889 bytes to shared
   ```

3. Your co-author does step 1 once on their computer, with the place of the folder there. Then they take what you sent.

   ```sh
   dvn fetch
   ```

   ```text title="dvn answers"
   fetched: 3 versions, 3 files, 13,889 bytes from shared
   the files of the newest come with: dvn checkout a49fba2ad1b4
   ```

   The versions are in their history now. The command in the second line puts the files of the newest one in place.

From then on: `dvn push` after you saved a version, `dvn fetch` to get what the others saved. Only what is new travels.

```text title="When there is nothing to do"
nothing to send: shared has every version
nothing new in shared
```

## Why this is safe in a synced folder

dvn only adds files to the folder. It never changes one that is there. So:

- Two of you can push at the same time.
- A push that was cut off, because the laptop was closed, does no harm. Push again.
- If Dropbox has not copied everything yet, `dvn fetch` takes what is complete and says how many versions are still `waiting`. Fetch again later.

## If you use Git for your code

With [dvn connected to Git](/recipes/track-data-alongside-a-git-repository/) you need neither command. `git push` sends the data to the folder before it sends the code, and `git pull` on the other computer fetches the data and puts the files in place. If you connected the project before you had this version of dvn, type `dvn git on` once more.

## Good to know

- The folder holds the data in full, and it is not encrypted. Whoever can open the folder can read the data.
- The folder only grows. It is no place to look into: the files in it have long names made of letters and digits, and only dvn reads them.
- To take data out for good, [forget it](/recipes/remove-a-participant-from-all-versions/) in your project first, and then in the folder: `dvn forget --force --remote shared loans.csv`. Your co-authors have to forget it on their computers as well, and Dropbox and OneDrive keep deleted files for some time.
- No shared folder? [Send the versions in one file](/recipes/send-data-to-a-co-author/).
