---
title: Work with co-authors on the same data
description: Share one dvn repository with your co-authors, send and bring versions with push and pull, and check that everybody has the same data files.
sidebar:
  label: Work with co-authors
---

When you and a co-author each have a dvn clone, `dvn push` sends your commits to the shared repository. Your co-author runs `dvn pull` to bring those commits into their copy. If you use `dvn git on`, [share the history of your Git branch](#share-the-history-of-a-git-branch) instead.

| What you have | Where to start |
|---|---|
| Two people and a shared drive | [Share a repository](#share-a-repository) |
| A published dataset | [Pull a revision from the website](/tutorials/pull-a-revision/). The example is read-only. |
| Code in Git | [Connect Git and dvn](#if-you-use-git-for-your-code) or [recover a submission in a fresh clone](/tutorials/git-tag/#try-it-in-a-fresh-clone) |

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
  bring them first:         dvn fetch origin
  merge the fetched branch: dvn merge origin/main
```

If you have no new commits of your own, `dvn pull` moves your branch forward. When you both have new commits, it fetches and stops. You can review what each of you changed before deciding how to combine the work.

```sh
dvn fetch
dvn log --graph --oneline HEAD...origin/main
dvn merge origin/main
```

The merge keeps both lines of history. If you prefer to replay your unpublished commits on top of theirs, use `dvn pull --rebase` in place of the merge.

If only one of you edited each file, check the result and push again. If you both changed the same file, `dvn merge` leaves your copy in place and names the file.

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

Git carries your code and `dvn.lock`. Share the data separately, either as files or through a dvn repository on a drive or server your team can access.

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

Run `dvn git on` once in each clone. If your co-author already has the files, dvn takes in those that match `dvn.lock`. Otherwise, [fetch the history](#share-the-history-of-a-git-branch) after setup.

- **The data follows the code.** After `git switch`, the files are those of the other branch, if dvn on this computer holds them. The same goes for `git reset --hard`, `git stash`, `git cherry-pick` and `git revert`.
- **You can name data by the code.** `dvn diff git:main` compares your files with the data that belongs to the branch `main`.
- **Save the data first, then the code:** use `dvn add` for any new data files, then `dvn commit -m "Update data"`. Review `git status`, stage your code and run `git commit`.

:::caution
`git clean -x` deletes the data files, because Git ignores them. Their history stays, so commit with dvn first and `dvn checkout --lock` brings them back. If you connected a project with dvn 0.3.0 or older, run `dvn git on` once more, so that the data also follows a reset and a stash.
:::

## Share the history of a Git branch

Your co-author wants to know who corrected a rate, when it changed and what the previous delivery said. Git carries the code and `dvn.lock`. A separate data repository carries the data commits.

**Check permission to share earlier versions.** A push includes old files, deleted rows, authors and messages. Everyone with access to the data repository can fetch the branches there. To share only the files behind a submission, run `dvn checkout git:v1-submitted --into package` and give the reviewer that folder instead.

Create a bare data repository once. Replace `/shared/paper.dvn` with a location both of you can reach. Git and dvn each have their own `origin`.

```sh
dvn init --bare /shared/paper.dvn
dvn remote add origin /shared/paper.dvn
```

On `main`, commit the data and code as usual. Review the data history, then send it before the code.

```sh
dvn log --oneline
dvn push
git push
```

One push sends the history leading to the current data commit on `main`. Changes on a separate branch stay local until you push that branch or merge it into one you share.

In a new Git clone, your co-author runs the first two commands once. The next three bring the history, restore the files for this Git commit and check every byte.

```sh
dvn git on
dvn remote add origin /shared/paper.dvn
dvn fetch
dvn checkout --lock
dvn status --exit-code git:HEAD
```

Your co-author can now trace the rate of loan 1004. The original messages and dates travel with the data.

```sh
dvn log --key loan=1004 --columns rate -- loans.csv
```

### Work on a correction together

Suppose you corrected `loans.csv` on a Git branch called `corrections`. After committing the data and lock, run `dvn push` and `git push -u origin corrections`. On `main` your co-author can review just that branch's changes without replacing a file.

```sh
git fetch
dvn fetch
dvn log HEAD..origin/corrections --key loan=1004 --columns rate -- loans.csv
dvn diff HEAD...origin/corrections -- loans.csv
```

The log shows who changed the rate on loan 1004. The three dots in the diff start the comparison where the branches split. Suppose you also corrected loan 1006 on `main`. Your edit stays out of the review. To see both sides' commits, run `dvn log --oneline HEAD...origin/corrections`.

To accept the correction, merge in Git. If Git reports a conflict, [resolve it first](/developers/git/#conflicts). If a co-author received the right file but a correction is missing from a merge shared with 0.8.0, [check the original clone](/developers/git/#corrections-saved-during-a-git-merge).

```sh
git merge origin/corrections
dvn checkout --lock
dvn status --exit-code git:HEAD
dvn log --graph --oneline
```

A fast-forward takes you to the correction along one line. If both sides had new data commits, follow the two lines down from the merge to see the versions it combined. [Read a worked example](/tutorials/merge-corrections/#read-the-merge). Use `dvn log HEAD^2` to read the incoming side of that merge. With `--key` an inherited rate appears under the original correction, just once. After checking the result, send `main` with `dvn push` and `git push`.

Try the [two-clone exercise](/tutorials/git-tag/#try-it-in-a-fresh-clone) on one computer. For older locks, see [projects started before 0.8](/developers/git/#projects-started-before-08).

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
