---
title: Publish the data of a paper so that readers get it with one command
description: Put the data that belongs to your paper into one file, upload it to a replication archive such as Zenodo or Dataverse, and let readers of your code fetch and verify it with a single dvn command.
---

Your code is on GitHub and the journal wants the data in an archive. You want a reader who clones the code to get exactly the data that the paper used, and to know that it is the right data.

This recipe is for a project [connected with Git](/recipes/track-data-alongside-a-git-repository/), where the small file `dvn.lock` in Git names the data of every commit.

## You: publish the data

1. Write the data of the submitted version into one file. Here the Git tag of the submission is `v1-submitted`.

   ```sh
   dvn bundle git:v1-submitted --output data.dvnb
   ```

   ```text title="dvn answers"
   bundled: 1 version, 2 files, 17,408 bytes in data.dvnb
   ```

2. Upload `data.dvnb` to the archive as you would any file, and copy the address that downloads it.

3. Put that address into the README of your code, with the command of the next section.

## Your reader: get the data

1. Clone the code and connect dvn. This also starts dvn in the folder.

   ```sh
   git clone https://github.com/you/paper
   cd paper
   dvn git on
   ```

2. Fetch the data and put the files in place.

   ```sh
   dvn checkout --lock --from https://example.org/files/data.dvnb
   ```

   ```text title="dvn answers"
   imported: 1 version, 2 files, 7,898 bytes from data.dvnb
   restored from dvn.lock: 2 files changed
     added  data/loans.csv
     added  data/survey.csv
   ```

3. Check.

   ```sh
   dvn status --lock
   ```

   ```text title="dvn answers"
   same: 2 files
   ```

   Every file is byte for byte the one that belongs to this commit of the code.

## Good to know

- dvn checks every part of the download before it takes anything. A file that was cut off or changed on the way is refused, and nothing in the project changes.
- The bundle holds the data in full, and it is not encrypted. Publish it only if the data may be public.
- The address has to give the file to everybody. If the archive wants a login, the reader downloads the file in the browser and types `dvn checkout --lock --from data.dvnb` with the file instead.
- A bundle of several versions works the same way: leave out `git:v1-submitted` to put every version into it. Then `dvn log` shows the reader the whole history.
- Without Git, [send the file](/recipes/send-data-to-a-co-author/) and let the reader type `dvn import`.
