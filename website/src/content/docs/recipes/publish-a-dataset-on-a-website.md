---
title: Publish a dataset with its history on a website
description: Put a dataset and all its versions on any web host, so that readers download it with one command, check that it arrived whole, and later get only what changed.
---

You want others to use your data: readers of a paper, a class, another group. A file on a website gives them one version. A dvn repository on the same website gives them every version, the notes that say what changed, and updates that download only the difference. The website only has to give files out, as every web space of a university, every static host and every storage bucket with a web address does. Nothing is installed there.

Check the entire history before publishing. Old versions, other branches, tags and commit messages may contain information that is absent from the latest file. Only publish a repository whose full contents you can share. For a group that pushes to the same repository, see [Share a repository over HTTPS](/recipes/share-a-repository-over-https/).

1. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and make the folder that goes on the website. It holds the history and no working files.

   ```sh
   dvn clone --bare . ../loans.dvn
   ```

   ```text title="dvn answers"
   cloned /home/ann/loans into /home/ann/loans.dvn as a bare repository: 1 commit, 1 chunk, 50 bytes
     main is at c53a6aed5cfd
   ```

2. Give that folder a name in your project, so that later versions get there with one command.

   ```sh
   dvn remote add web ../loans.dvn
   ```

   ```text title="dvn answers"
   added web: /home/ann/loans.dvn
   ```

3. Copy the folder `loans.dvn` to your website, with whatever you use to put files there: the upload page of the host, a mounted web folder, or a command such as `rsync`. Keep the folder as it is, with everything in it.

   ```sh
   rsync -a ../loans.dvn/ ann@www.example.org:public_html/loans.dvn/
   ```

4. Tell your readers the address. They install dvn and type one line.

   ```sh
   dvn clone https://www.example.org/~ann/loans.dvn
   ```

   ```text title="dvn answers"
   cloned https://www.example.org/~ann/loans.dvn into /home/ben/loans: 1 commit, 1 chunk, 50 bytes
     on main at c53a6aed5cfd, which follows origin/main: 1 file in place
   ```

   Readers can now run `cd loans` and `dvn log` to see the recent versions and your notes. Every piece was checked on arrival against an ID that follows from its content, so a download that was cut short or changed on the way does not pass.

To see what your readers get, [try a published dataset with two versions](/tutorials/pull-a-revision/).

## Publish a newer version

In your original project, check `dvn status -sb`. These commands assume you are on `main` and already track `data/loans.csv`. Save the revised file, then review `dvn log` before sending the new commits to the folder and uploading it.

```sh
dvn commit -m "Add loan 4" -- data/loans.csv
```

After checking the commits, publish them.

```sh
dvn push web main
rsync -a ../loans.dvn/ ann@www.example.org:public_html/loans.dvn/
```

```text title="dvn answers"
pushed main to web, c53a6aed5cfd -> 81590f8f1d64: 1 commit, 1 chunk, 61 bytes
```

Readers run `dvn pull` inside their local `loans` folder to download the changes.

```sh
dvn pull
```

```text title="dvn answers"
fetched origin: 1 commit, 1 chunk, 61 bytes
  forward  origin/main  c53a6aed5cfd -> 81590f8f1d64
moved main forward to 81590f8f1d64: 1 file changed
  modified  data/loans.csv
```

## Names for versions

A name such as `published` or `v1` travels too, so that a paper can say which version it used. Give the name and send it:

```sh
dvn tag v1
dvn push web main --tags
```

Readers get the names with their next `dvn pull`, and `dvn checkout v1 --into loans-v1` writes a separate copy without changing their working files.

## If something goes wrong

**dvn says `not-a-repository`.** The address does not lead to the folder. Open the address followed by `/FORMAT` in a browser: if the browser does not get a small file, the folder is somewhere else on the site, or the upload left files out.

**dvn says `login-required`.** The web space is protected, and dvn has no login to send. dvn gets the login from Git: install Git, and the next command asks for the user name and the password as Git would. Readers of public data should not need one, so check whether the folder is really open.

**dvn says `read-only` after `dvn push`.** A reader cannot send versions to a website, and neither can you. Push to the folder on your own computer, as above, and upload it.

**A reader gets an error while you are uploading.** Half of a new version was there. Nothing is harmed on either side: the reader runs the command again when the upload is done.

## Related

- [Name the data version before you submit a paper](/recipes/name-a-version-before-submitting/)
- [Put the data of a paper into a folder for a replication package](/recipes/replication-package-folder/)
- [Share a repository over HTTPS](/recipes/share-a-repository-over-https/)
- [Work with co-authors on the same data](/guide/coauthors/)
