---
title: Work with co-authors on the same data
description: Check that you and your co-authors have the same data files, and keep code and data together if you use Git.
sidebar:
  label: Work with co-authors
---

dvn doesn't send data to other people. You share the files as you do now, for example on a university drive. What dvn adds is an answer to the question whether you all have the same ones.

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

You type `dvn git on` once on each computer. A co-author who cloned the project puts the data files in their places first: dvn then takes every file that is exactly what `dvn.lock` names into its history there. From then on:

- **The data follows the code.** After `git switch`, the files are those of the other branch, if dvn on this computer holds them. The same goes for `git reset --hard`, `git stash`, `git cherry-pick` and `git revert`.
- **You can name data by the code.** `dvn diff git:main` compares your files with the data that belongs to the branch `main`.
- **Save the data first, then the code:** `dvn commit`, then `git add -A` and `git commit`.

:::caution
`git clean -x` deletes the data files, because Git ignores them. Their history stays, so commit with dvn first and `dvn checkout --lock` brings them back. If you connected a project with dvn 0.3.0 or older, run `dvn git on` once more, so that the data also follows a reset and a stash.
:::

## Your co-author's side

Your co-author gets the code and `dvn.lock` from Git, and the data from where you share it. This one command says whether each file is the right one:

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

Run `dvn diff --no-index` on your file and theirs:

```sh
dvn diff --no-index data/loans.csv their-loans.csv --limit 0
```

It says `identical`, or what differs.

:::note
Let only one person work in a repository. dvn has not been tested on network drives or in folders that Dropbox, OneDrive or similar programs keep in step. Keep the project on your own disk, and share copies of the data files.
:::

[dvn and Git](/developers/git/) has the details: merging, conflicts, and what the connection sets up.
