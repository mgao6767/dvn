# rdv and Git

A Git commit says which code gave a result. With `rdv.lock` it also says which data did, byte for byte, and the data itself stays out of Git.

```sh
rdv git on                       # once in each clone
rdv add data                     # the files that rdv keeps, and Git leaves out
rdv commit -m "Add 2024"         # stores the data and writes rdv.lock
git add -A
git commit -m "Add 2024"         # code and lock together

git switch robustness            # the data follows
git diff main                    # rows and columns, not two IDs
rdv diff git:v1-submitted        # what changed in the data since that Git tag
rdv status --lock                # is this the data that the code was committed with?
```

rdv copies no data between computers. A colleague gets the code and the lock from Git, and the data from where you usually put it.

## The lock

```toml
version = 1

["data/funds.dta"]
id = "b07c…"
bytes = 65208320

["data/loans.csv"]
id = "3f9a…"
bytes = 81340211
```

- **The ID follows from the bytes of the file alone.** Two people with the same file have the same ID, without exchanging anything.
- **The same data gives the same lock.** It has no time, message or commit of rdv in it, so Git shows a change only if the data changed.
- **Once the file is there, it counts.** `status`, `diff` without a revision, `commit` and `commit -- PATH` compare with the lock and no longer with the latest rdv commit, because after `git switch` that can be the one of another branch. `HEAD`, `log` and `revert` keep their meaning. The history of rdv stays a single line in which every commit of every branch is kept.
- **Without the file, nothing is different.** To stop using it, run `rdv git off` and delete `rdv.lock`.

`rdv commit` rewrites the lock. Commit it with Git afterwards.

**A commit does not take back what Git changed.** After `git pull` or `git reset`, the lock may name a version of a file that is not on your disk. `rdv commit` then stops with `behind-lock` or `not-held` and names the file, because it would put the old version back into the lock. You can:

- bring the file in line with `rdv checkout --lock`,
- commit only your own files with `rdv commit -m "..." -- PATH`. The lock then goes on naming the new version of the other file, also if it is not held here,
- name the file as well if you do mean to replace it.

A repository with `--profile fixed` cannot have a lock.

## What `rdv git on` sets up

| Where | What |
|---|---|
| `rdv.lock` | The files of the last rdv commit. A lock that came with the clone is kept |
| `.gitignore`, and `info/exclude` of this clone | One line for each data file, so that `git add -A` leaves it out. The second list does not change with the branch |
| `.gitattributes`, and the configuration of this clone | `git diff` shows rows for `rdv.lock`, and `git merge` merges it file by file |
| Hooks `post-checkout`, `post-merge`, `post-rewrite` | The data follows the branch |
| Hook `pre-commit` | One line if the data is not what the lock says, or if data is about to get into Git |

`rdv.lock`, `.gitignore` and `.gitattributes` belong in Git. The configuration and the hooks are not part of a clone, so everybody runs `rdv git on` once. Without it, `rdv checkout --lock` does the same by hand.

- A hook that you have already is not changed. rdv prints the line to add to it.
- The hooks never stop Git. They print one line if they did something or if there is something to do.
- A data file that Git already tracks stays in Git until you run `git rm --cached` on it. **Older Git commits still hold it. If you switch to one, Git writes its version over yours without asking,** because the file is ignored now. rdv cannot prevent this. It names such files. Commit with rdv before you switch.
- **`git clean -x` and `git stash --all` take your data files away,** because Git ignores them. Commit with rdv first: what is not committed is lost. Without `-x` they are safe.
- **The history in `.rdv` stays.** Git leaves a folder alone that is a repository of its own, and rdv marks `.rdv` as one: the file `.rdv/.git` points to the small folder `rdv` in Git's own, and a line in `info/exclude` makes Git ignore `.rdv`. Any command of rdv writes them if they are missing, in a new clone or after `git init`, and none asks Git where they are in place. Until one has run in a new Git repository, nothing keeps `git clean -x` from the history, so run `rdv status` once after `git init`. Git itself refuses to work inside `.rdv`. **`git clean -ff`, with the force given twice, deletes the history as well.** So does deleting the folder. Git 2.45 and 2.53 were tested.
- **Another working tree of Git,** from `git worktree add`, has no data. Compare with `rdv status --lock`, or run `rdv init` in it and put the data there. **`git worktree remove` then deletes that data and its history without asking.** `git worktree lock .` makes Git refuse.
- `rdv git off` takes back the hooks, the configuration, and its lines for data files in `info/exclude` and `.gitattributes`. What keeps Git from the history stays.

> **What others can see.** The lock shows names, sizes and IDs of your data files to everybody who can see the Git repository. An ID does not reveal the content, but whoever has the same file can recognise it.

## Getting the data of a branch

`rdv checkout --lock` puts the files back that the lock names, and the hooks run it for you.

- **It replaces a file only if its content is in a commit of rdv.** Then nothing can be lost. If one file has changes that are not committed, nothing is changed at all, and rdv names the file.
- A file that the lock does not name is removed if its content is in a commit, and is otherwise left as it is.
- `git reset --hard`, `git stash`, `git cherry-pick` and `git revert` run no such hook. `rdv status --lock` then shows what does not match, and `rdv checkout --lock` puts it right.

`rdv status --lock` says for each file:

| State | Meaning |
|---|---|
| `same` | It is what the lock names |
| `other` | It is another version, which a commit holds. `rdv checkout --lock` brings the right one |
| `changed` | No commit holds this content. Commit it, or discard it with `rdv checkout --lock --force` |
| `missing` | There is no such file |

It also works in a clone that has no rdv repository. The states are then `same`, `different` and `missing`: enough to find out whether the data you were given is the data of the paper. With `--exit-code` the command ends with 1 if anything is not `same`.

**Content that is not held here.** After `git pull` the lock can name data that a colleague committed on another computer. `status --lock` says that it is not held, and commands that need it end with `not-held`. Copy the file to its place and commit it with rdv. Until then you can commit your own files by naming them.

## Git revisions

`git:REV` stands for the data that the lock named in that Git commit, wherever rdv takes a revision:

```sh
rdv diff git:main                              # the working files with those of main
rdv diff git:v1-submitted git:v2-submitted     # two submissions
rdv show git:main:data/loans.csv
rdv checkout git:v1-submitted --output old.csv -- data/loans.csv
```

## Conflicts

Two branches that change different data files merge by themselves. If Git reports a conflict in `rdv.lock`, decide whose data counts:

```sh
git checkout --theirs -- rdv.lock      # or --ours
rdv checkout --lock
git add rdv.lock
```

Until then every command of rdv stops with `bad-lock` and prints these commands. If the lock was added to Git with the marks of the conflict in it, as `git add -A` does, the two commands would only bring the marks back. rdv then names the commits whose lock is whole, with a command for each: `git checkout 1a2b3c4d5e6f -- rdv.lock`.

This takes the whole lock of one side. To take single files from the other one, run `rdv checkout git:BRANCH -- PATH` and `rdv commit -m "..." -- PATH` afterwards.

After a merge no commit of rdv has all the files together. `rdv commit` makes one, which a tag can name.

## Tags of rdv

People who do not use Git can name a version as well:

```sh
rdv tag submitted                # the data as it is committed now
rdv tag first-draft HEAD~4       # an earlier one
rdv tag                          # list them
rdv diff submitted               # a tag works wherever a revision does
rdv tag --delete first-draft
```

With a lock, a tag without a revision names the commit that has the files of the lock. After `git switch` that is not always the latest one. For the same reason `rdv revert HEAD` is refused if the latest commit belongs to another branch.

A tag is never moved. Delete it first if it should name another commit.
