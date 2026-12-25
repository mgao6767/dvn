---
title: Work with co-authors on the same data
description: Send versions of your data to co-authors in one file or through a shared folder such as Dropbox, check that you all have the same files, and keep code and data together with Git.
sidebar:
  label: Work with co-authors
---

dvn keeps the history of your data on your own disk. To give versions to a co-author you need no server: a file that you pass on, or a folder that you both reach, is enough.

## Pass the data on in one file

A bundle is one file with versions of your data and all of their history.

```sh
dvn bundle --output data.dvnb
```

```text title="dvn answers"
bundled: 3 versions, 3 files, 26,907,136 bytes in data.dvnb
```

Send `data.dvnb` as you send any file. Your co-author types:

```sh
dvn import data.dvnb
```

```text title="dvn answers"
imported: 3 versions, 3 files, 26,830,506 bytes from data.dvnb
the files of the newest come with: dvn checkout 0f2a19a31feb
```

Later you only send what is new. If your co-author has everything up to the version before the last one:

```sh
dvn bundle --since HEAD~1 --output new.dvnb
```

That file is small: it holds what changed, not the whole data again.

## Share a folder

If you both reach a folder, on a university drive or in Dropbox or OneDrive, give it a name once on each computer:

```sh
dvn remote add shared D:\Dropbox\loans-data
```

After `dvn commit`, send your versions there:

```sh
dvn push
```

And take what the others sent:

```sh
dvn fetch
```

You can both push at the same time. dvn only ever adds files to the folder, so nothing in it is written over, and a push that was cut off does no harm.

:::caution
A bundle and a shared folder hold your data in full, and they are not encrypted. Whoever can open them can read the data. Give access as carefully as you would to the data files themselves.
:::

:::note
Keep the project itself on your own disk, not in a folder that Dropbox or OneDrive keeps in step. Only the shared folder for `dvn push` belongs there.
:::

## If you use Git for your code

Git keeps the code, dvn keeps the data, and a small text file named `dvn.lock` ties them together. It lists every data file with an ID that follows from its content. The data itself never goes into Git.

In the folder of your Git project:

```sh
dvn git on
dvn add data
dvn commit -m "Data as received"
git add -A
git commit -m "Data as received"
```

`dvn commit` puts `dvn.lock` into the next Git commit by itself. `git add -A` is for your code.

`dvn git on` sets up everything, so you need no `dvn init` before it. Each dvn commit names you as Git does, with the name and the address that Git has for you. `dvn log` shows them.

You type `dvn git on` once on each computer. A co-author who cloned the project then gets the data with `dvn fetch` from the folder you share, or with `dvn import` from a bundle, and `dvn checkout --lock` puts the files in their places. From then on:

- **The data follows the code.** After `git switch`, the files are those of the other branch, if dvn on this computer holds them. The same goes for `git reset --hard`, `git stash`, `git cherry-pick` and `git revert`.
- **You can name data by the code.** `dvn diff git:main` compares your files with the data that belongs to the branch `main`.
- **Save the data first, then the code:** `dvn commit`, then `git add -A` and `git commit`.
- **Git carries the data along.** With a shared folder, `git push` sends your data versions there before it sends the code, and `git pull` on the other computer brings them and puts the files in place. Neither of you types `dvn push` or `dvn fetch`.

:::caution
`git clean -x` deletes the data files, because Git ignores them. Their history stays, so commit with dvn first and `dvn checkout --lock` brings them back. If you connected a project with dvn 0.3.0 or older, run `dvn git on` once more, so that the data also follows a reset and a stash.
:::

## Your co-author's side

Your co-author gets the code and `dvn.lock` from Git, and the data from the shared folder or a bundle. This one command says whether each file is the right one:

```sh
dvn status --lock
```

It works without `dvn init`, so it is also a quick check for a replicator: is this the data of the paper?

| Answer | Meaning |
|---|---|
| `same` | It is exactly the file that belongs to this code |
| `different` | It is another version |
| `missing` | The file is not there |

Everybody who can see the Git project can see the names, sizes and IDs of the data files, but not what is in them.

## If you don't use Git

Run `dvn diff --files` on your file and theirs:

```sh
dvn diff --files data/loans.csv their-loans.csv --limit 0
```

It says `identical`, or what differs.

:::note
Let only one person work in a repository. Each of you has your own, and versions go between them as shown above.
:::

[dvn and Git](/developers/git/) has the details: merging, conflicts, and what the connection sets up.
