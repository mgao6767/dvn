---
title: Work with co-authors on the same data
description: Share one dvn repository with your co-authors, send and bring versions with push and pull, and check that everybody has the same data files.
sidebar:
  label: Work with co-authors
---

When you and a co-author each have a clone, `dvn push` sends your commits to the shared repository. Your co-author runs `dvn pull` to bring those commits into their copy.

| What you have | Where to start |
|---|---|
| Two people and a shared drive | [Share a repository](#share-a-repository) |
| A published dataset | [Pull a revision from the website](/tutorials/pull-a-revision/). The example is read-only. |
| Code in Git | [Check the data against dvn.lock](#if-you-use-git-for-your-code) |

You can [practice pushing and pulling on one computer](/tutorials/share-changes/). The tutorial uses two folders and a local repository.

## Share a repository

Put one shared repository where everybody can reach it, such as the drive of your group. It holds the versions and no working files:

```sh
dvn init --bare /mnt/group/loans.dvn
```

Have one person make the first copy on their own disk. The shared repository is still empty.

```sh
dvn clone /mnt/group/loans.dvn loans
cd loans
```

Put the initial file, here `loans.csv`, in this copy. Save it and send the first version.

```sh
dvn add loans.csv
dvn commit -m "Loans as received"
dvn push
```

Now everyone else can run the same `clone` and `cd` commands and start with the data in place. If you cloned before the first push, run `dvn pull`. After that, use these commands as needed.

```sh
dvn push     # send your versions
dvn pull     # bring the versions of the others
```

```text wrap
pushed main to origin, 68fd760c1233 -> e156c9acdd7d: 1 commit, 1 chunk, 1,204 bytes
```

`origin` names the repository you cloned. Run `dvn status` to check whether your branch is ahead of it or behind it. For example, `ahead of origin/main by 1 commit` means you have one commit to push.

### When a co-author pushed first

Then your push is refused, and nothing is lost:

```text wrap
error[not-fast-forward]: origin has commits on main that are not here, and the push would drop them
  bring them and merge: dvn pull origin main
```

`dvn pull` brings their versions and merges them with yours. Files that only one of you changed need nothing more: push again.

If both of you changed the same file, dvn writes nothing into it. The file stays as you have it, and `dvn pull` names it:

```text
unmerged: 1 file that both sides changed. The merge of e156c9acdd7d into main is open
  both modified  loans.csv
```

Look at what your co-author did with `dvn diff --theirs`, make the file right, and end the merge:

```sh
dvn add loans.csv
dvn merge --continue
dvn push
```

[Merge two branches](/guide/merging/) explains each step. After your co-author runs `dvn pull`, both of you have the same files and the same list of versions.

:::caution
Keep the shared repository on a real disk or a network drive. Do not put it into a folder that Dropbox, OneDrive, iCloud Drive or a similar program copies: such a program copies the history file by file, and two people who push at the same time leave conflicting copies. On a real drive, dvn lets one person write at a time and the other waits.
:::

## A shared repository on a server

If your group has a server that you log in to with `ssh`, the shared repository can be there. Install dvn on the server, and make the repository once:

```sh
ssh ann@server.example.org dvn init --bare data/loans.dvn
```

Each person then clones it with the same name that `ssh` uses, a colon and the folder:

```sh
dvn clone ann@server.example.org:data/loans.dvn loans
```

`dvn push` and `dvn pull` work as before. dvn uses your `ssh` login and starts its own program on the server for the length of one command. Nothing keeps running there, and nobody gets in who could not log in already.

## A shared repository behind a web server

A group whose members have no `ssh` login on one machine can use a web address instead, with a user name and a password for each person. Whoever runs the web server sets this up once: see [Share a repository over HTTPS](/recipes/share-a-repository-over-https/). For everybody else it is a clone as any other:

```sh
dvn clone https://data.example.org/dvn/loans.dvn loans
```

dvn asks Git for the login. Whether you need to type it again depends on how Git stores credentials on your computer.

## A repository that everybody may read

A repository can also be on a website, for readers who only take from it. They clone it by its web address, and `dvn pull` brings what you publish later. See [Publish a dataset with its history on a website](/recipes/publish-a-dataset-on-a-website/).

## If you use Git for your code

In a project with `dvn git on`, the branches are those of Git, and `git push` and `git pull` take the code and `dvn.lock` to your co-authors. dvn does not send the data there: you share the files as you do now, for example on a university drive, and dvn says whether everybody has the right ones.

Git keeps the code, dvn keeps the data, and a small text file named `dvn.lock` ties them together. It lists every data file with an ID that follows from its content. Before you start, check `git status`. Files already tracked by Git stay tracked until you [take them out of Git](/recipes/track-data-alongside-a-git-repository/).

In the folder of your Git project:

```sh
dvn git on
dvn add data
dvn commit -m "Data as received"
git add .gitattributes .gitignore dvn.lock
git diff --cached --name-only
git commit -m "Data as received"
```

`dvn commit` puts `dvn.lock` into the next Git commit by itself. Stage code separately by name. Check that no datasets appear in the list of staged files.

`dvn git on` sets up everything, so you need no `dvn init` before it. Each dvn commit names you as Git does, with the name and the address that Git has for you. `dvn log` shows them.

Run `dvn git on` once in each clone. A co-author who cloned the project puts the data files in their places first: dvn then takes every file that is exactly what `dvn.lock` names into its history there. From then on:

- **The data follows the code.** After `git switch`, the files are those of the other branch, if dvn on this computer holds them. The same goes for `git reset --hard`, `git stash`, `git cherry-pick` and `git revert`.
- **You can name data by the code.** `dvn diff git:main` compares your files with the data that belongs to the branch `main`.
- **Save the data first, then the code:** use `dvn add` for any new data files, then `dvn commit -m "Update data"`. Review `git status`, stage your code and run `git commit`.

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
Let only one person work in a folder with working files. Each person has their own clone on their own disk, and versions go between clones with `dvn push` and `dvn pull`. dvn has not been tested in folders that Dropbox, OneDrive or similar programs keep in step.
:::

[dvn and Git](/developers/git/) has the details: merging, conflicts, and what the connection sets up.
