# dvn and Git

A Git commit says which code gave a result. With `dvn.lock` it also says which data did, byte for byte, and the data itself stays out of Git.

```sh
dvn git on                       # once in each clone. No dvn init is needed before
dvn add data                     # the files that dvn keeps, and Git leaves out
dvn commit -m "Add 2024"         # stores the data, writes dvn.lock and stages it for Git
git add -A                       # your code
git commit -m "Add 2024"         # code and lock together

git switch robustness            # the data follows
git reset --hard HEAD~1          # here too, and after a stash, a cherry-pick or a revert
git diff main                    # rows and columns, not two IDs
dvn diff git:v1-submitted        # what changed in the data since that Git tag
dvn checkout git:v1-submitted --into package   # the data of that tag, in a folder of its own
dvn status --lock                # is this the data that the code was committed with?
```

dvn copies no data between computers. A colleague gets the code and the lock from Git, and the data from where you usually put it.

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
- **The same data gives the same lock.** It has no time, message or commit of dvn in it, so Git shows a change only if the data changed.
- **Once the file is there, it counts.** `status`, `diff` without a revision, `commit` and `commit -- PATH` compare with the lock and no longer with the latest dvn commit, because after `git switch` that can be the one of another branch. `HEAD`, `log` and `revert` keep their meaning. The history of dvn stays a single line in which every commit of every branch is kept.
- **Without the file, nothing is different.** To stop using it, run `dvn git off` and delete `dvn.lock`.

`dvn commit` rewrites the lock and adds it to the index of Git, as `git add dvn.lock` does. So the next `git commit` has it, also if you add nothing yourself, and `git status` lists it under the changes to be committed. `dvn revert` does the same.

- `.gitignore` goes along if all that Git does not have of it yet are lines of dvn. If you changed it as well, it stays yours to add.
- Until the Git commit, `git diff --cached` shows the rows that changed. `git diff` alone shows nothing more, because the lock is staged.
- If you want the lock out of the next commit, run `git restore --staged dvn.lock`. Git then says before each commit that the lock is not in it.
- Where Git ignores `dvn.lock`, nothing is added. If Git refuses, the data is committed all the same, and a warning named `not-staged` gives the command.

**A commit does not take back what Git changed.** After `git pull` or `git reset`, the lock may name a version of a file that is not on your disk. `dvn commit` then stops with `behind-lock` or `not-held` and names the file, because it would put the old version back into the lock. You can:

- bring the file in line with `dvn checkout --lock`,
- commit only your own files with `dvn commit -m "..." -- PATH`. The lock then goes on naming the new version of the other file, also if it is not held here,
- name the file as well if you do mean to replace it.

A repository with `--profile fixed` cannot have a lock.

## Table IDs in the lock

A file can change in every byte and hold the same data: Stata writes the time of saving into a file, and a sort moves every row. The lock names a file by its bytes, so `dvn status --lock` calls such a file `changed`, or `different` for a reader without a repository.

```sh
dvn git on --table-ids
```

From then on `dvn.lock` also keeps the [table ID](interface.md#the-table-id) of each file: an ID of its column names and values alone. `dvn status --lock` adds `(the same table: other bytes, the same columns and values)` to a file that differs only in how it is written, and `"same_table":true` with `--json`. This also works for a reader who has only the lock and the files.

- The lock itself says that it keeps table IDs, with `version = 2` and `tables = "t1"`. So it stays on for every clone, and a commit by a colleague keeps the IDs up to date. dvn 0.4.0 and before do not read such a lock and say so: everybody needs a later version.
- A commit reads each new or changed table once more to work out its ID, about a second for a million rows. A file that did not change is not read again.
- A file that holds no table that dvn reads has no table ID, and nothing more is said about it.
- Merging a branch that has table IDs with one that has none gives no conflict. The merged lock keeps them, and the next commit fills in those that the merge could not know.
- `dvn git on --no-table-ids` writes the lock as it was before, with `version = 1`.
- The same table ID means the same table. A table ID that differs does not always mean other data: see [what the ID stands for](interface.md#the-table-id).

This is experimental until a release says otherwise.

## Starting in a project that uses Git

One command sets up all of it, in a project of your own and in a clone:

```sh
dvn git on
```

- **Where there is no repository of dvn yet, it starts one,** as `dvn init` does: in the folder of the `dvn.lock` that came with the clone, or else in the folder you are in.
- **In a clone, it takes over the data that is there.** A co-author gets the code and the lock from Git and puts the data files in their places. Every file that is byte for byte what the lock names goes into the history of this computer, in one commit. From then on the data follows `git switch` and `git pull` as far as this computer has seen the versions.
- A file that is not what the lock names is left alone, and one line says how to see which: `dvn status --lock`.

## Who committed, and with which code

Each dvn commit says who made it, as Git would say it for a commit of its own: `GIT_AUTHOR_NAME` and `GIT_AUTHOR_EMAIL`, then `user.name` and `user.email` of the clone or of the user. So the history of the data and the history of the code name the same person, and nothing has to be set up. `DVN_AUTHOR="Name <email>"` says another, and `DVN_AUTHOR=` nobody.

A commit also keeps the ID of the Git commit that was checked out when it was made. If you commit your code before you run it, that is the code the data was made with.

```text
$ dvn log
commit 4be0a9d27c11  2026-03-02T10:15:00Z  0 added, 1 modified, 0 removed  git: main
  author: Ada Lovelace <ada@example.org>  code: 9f3c2ab41d07
    Add 2024
```

With `--json`, a commit has `author`, `email` and `code`. All three are part of the ID of the commit, so they cannot change later. They stay on this computer like the rest of the history: Git gets the lock, which names no person.

A repository from dvn 0.3.0 or before says nobody until the first commit that does. From that commit on, an dvn up to 0.3.0 does not open it any more, and dvn says so once.

## What `dvn git on` sets up

| Where | What |
|---|---|
| `dvn.lock` | The files of the last dvn commit. A lock that came with the clone is kept |
| `.gitignore`, and `info/exclude` of this clone | One line for each data file, so that `git add -A` leaves it out. The second list does not change with the branch |
| `.gitattributes`, and the configuration of this clone | `git diff` shows rows for `dvn.lock`, and `git merge` merges it file by file |
| Hooks `post-checkout`, `post-merge`, `post-rewrite`, `post-index-change` | The data follows the branch, and whatever else makes Git change the files of the working tree |
| Hook `pre-commit` | One line if the data is not what the lock says, or if data is about to get into Git |
| Hook `pre-push` | `git push` sends the commits of dvn to its remotes first, if there are any |

`dvn.lock`, `.gitignore` and `.gitattributes` belong in Git. The configuration and the hooks are not part of a clone, so everybody runs `dvn git on` once. Without it, `dvn checkout --lock` does the same by hand.

- A hook that you have already is not changed. dvn prints the line to add to it.
- The hooks never stop Git. They print one line if they did something or if there is something to do.
- Git runs `post-index-change` each time it has written its index, so also after `git add`. The hook ends at once unless Git says that it changed working files, and dvn is started only then. On Windows, where starting the shell of a hook takes some hundredths of a second, this is what `git add` takes longer.
- **A clone that was connected by dvn 0.5.0 or before** lacks the newest hooks: `post-index-change` came with 0.4.0 and `pre-push` after 0.5.0. Run `dvn git on` there once more to get them.
- A data file that Git already tracks stays in Git until you run `git rm --cached` on it. **Older Git commits still hold it. If you switch to one, Git writes its version over yours without asking,** because the file is ignored now. dvn cannot prevent this. `dvn add` skips such a file and names it, and the hooks name it too. Commit with dvn before you switch.
- **`git clean -x` and `git stash --all` take your data files away,** because Git ignores them. Commit with dvn first: what is not committed is lost. After the stash, dvn puts back at once every file that a commit holds. After `git clean -x`, `dvn checkout --lock` does. Without `-x` they are safe.
- **The history in `.dvn` stays.** Git leaves a folder alone that is a repository of its own, and dvn marks `.dvn` as one: the file `.dvn/.git` points to the small folder `dvn` in Git's own, and a line in `info/exclude` makes Git ignore `.dvn`. Any command of dvn writes them if they are missing, in a new clone or after `git init`, and none asks Git where they are in place. Until one has run in a new Git repository, nothing keeps `git clean -x` from the history, so run `dvn status` once after `git init`. Git itself refuses to work inside `.dvn`. **`git clean -ff`, with the force given twice, deletes the history as well.** So does deleting the folder. Git 2.45 and 2.53 were tested.
- **Another working tree of Git,** from `git worktree add`, has no data. Compare with `dvn status --lock`, or run `dvn init` in it and put the data there. **`git worktree remove` then deletes that data and its history without asking.** `git worktree lock .` makes Git refuse.
- `dvn git off` takes back the hooks, the configuration, and its lines for data files in `info/exclude` and `.gitattributes`. What keeps Git from the history stays.

> **What others can see.** The lock shows names, sizes and IDs of your data files to everybody who can see the Git repository. An ID does not reveal the content, but whoever has the same file can recognise it.

## Getting the data of a branch

`dvn checkout --lock` puts the files back that the lock names, and the hooks run it for you.

- **It replaces a file only if its content is in a commit of dvn.** Then nothing can be lost. If one file has changes that are not committed, nothing is changed at all, and dvn names the file.
- A file that the lock does not name is removed if its content is in a commit, and is otherwise left as it is.
- The data also follows `git reset --hard`, `git stash`, `git stash pop`, `git cherry-pick`, `git revert`, and each step of a rebase. Git tells the hook `post-index-change` that it changed working files, and dvn then compares them with the lock. This needs Git 2.22, of 2019, or later.
- Two things move no data: taking the lock alone from another commit, as `git checkout main -- dvn.lock` and `git restore --source main dvn.lock` do, and editing it. `dvn status --lock` then shows what does not match, and `dvn checkout --lock` puts it right.
- While a merge has stopped with a conflict in the lock, nothing follows. See [conflicts](#conflicts).

`dvn status --lock` says for each file:

| State | Meaning |
|---|---|
| `same` | It is what the lock names |
| `other` | It is another version, which a commit holds. `dvn checkout --lock` brings the right one |
| `changed` | No commit holds this content. Commit it, or discard it with `dvn checkout --lock --force` |
| `missing` | There is no such file |

It also works in a clone that has no dvn repository. The states are then `same`, `different` and `missing`: enough to find out whether the data you were given is the data of the paper. With `--exit-code` the command ends with 1 if anything is not `same`.

**Content that is not held here.** After `git pull` the lock can name data that a co-author committed on another computer. With a remote, the hook fetches it and puts it in place: see [data that a co-author committed](#data-that-a-co-author-committed). Without one, `status --lock` says that it is not held, and commands that need it end with `not-held` and name the next step, `dvn fetch` or `dvn import`. Until then you can commit your own files by naming them.

## Data that a co-author committed

Git carries the lock, which names the data by its content. dvn carries the content, through a folder or in a file. IDs of files depend on their content alone, so they are the same in every repository, and nothing else has to agree between two of them.

**With a remote**, which is a folder that all of you reach:

```sh
dvn remote add shared D:\Dropbox\loans-data    # once in each clone
dvn commit -m "Add 2024"                       # as before
git commit -am "Add 2024"
git push                                       # the code and the lock, and the data into the folder
```

`git push` runs `dvn push` for every remote before Git sends anything, through the hook `pre-push`, and says one line if versions went. A folder that cannot be reached does not stop Git: the line names the command for later, `dvn push NAME`. On the other side `git pull` is all. After a merge, a switch or a rebase the hook looks whether the lock names content that no commit here holds. If so, and the repository has a remote, it fetches from it, and then puts the files in place as it always does. If the content is in no remote yet, for example because the folder was out of reach when it was pushed or a service has not copied it yet, nothing changes, `dvn status --lock` says that the content is not held, and `dvn fetch` followed by `dvn checkout --lock` brings it later.

**Without a remote**, in a bundle:

```sh
dvn bundle git:main --output data.dvnb         # the data of a commit of Git
dvn bundle --since git:v1 --output new.dvnb    # every commit after v1, for whoever has v1
dvn import data.dvnb                           # there, and then: dvn checkout --lock
dvn checkout --lock --from data.dvnb           # or both in one, also from a web address
```

What arrives becomes commits in the line of the repository that takes it. `dvn log` shows for each the author, and `from:` with the commit that it was first and the time of that one. A last commit, `Took 2 versions from shared`, has the files that the last commit had before, so `dvn status` says what it said before and no working file is touched. Your own commits that come back from a co-author are known and not added again.

Both repositories must cut and store their files in the same way. That is so unless one of them was made with `dvn init --profile` or `--storage`. [Bundles and remotes](guide.md#bundles-and-remotes) has the rest: what a remote holds, why two people can push at once, and what happens to data that was forgotten.

## Git revisions

`git:REV` stands for the data that the lock named in that Git commit, wherever dvn takes a revision:

```sh
dvn diff git:main                              # the working files with those of main
dvn diff git:v1-submitted git:v2-submitted     # two submissions
dvn show git:main:data/loans.csv
dvn checkout git:v1-submitted --output old.csv -- data/loans.csv
```

`git show` and `git log -p` show the two IDs of a file, as for any text. With `--ext-diff` they show rows, as `git diff` does: `git log -p --ext-diff -- dvn.lock`.

**Which data does each branch use?** `dvn log` names the branches and tags of Git beside the commit that has their data:

```text
commit 7d8fcf19f665  2026-12-24T09:30:00Z  0 added, 1 modified, 0 removed  git: robustness
    Winsorise returns
commit a225c6e8e734  2026-12-20T14:02:11Z  1 added, 0 modified, 0 removed  git: main, v1-submitted
    Add 2024
```

**Which commits of Git used this version?** The lock holds the ID of every file, so Git can search for it: `git log -S 3f9a41c2 -- dvn.lock` lists the commits where this version came in or went out. `dvn log` and `dvn status --lock` show the IDs.

## A folder with the data of a commit

```sh
dvn checkout git:v1-submitted --into package                    # every data file of that tag
dvn checkout git:v1-submitted --into package -- data/loans.csv  # only this one
```

Each file is written at its path below the folder, so `package/data/loans.csv` here. Together with `git archive v1-submitted`, that is the code and the data of a submission, for a replication package or a co-author. Nothing in your working files changes.

- No file is replaced. If one of the places is taken, or a content is not held here, nothing is written.
- A revision of dvn works as well: `dvn checkout submitted --into package`.

## Forgetting data that Git still names

`dvn forget` takes old versions of a file out of the history for good. A branch or a tag of Git may still name one of them in its lock. That keeps nothing, because the command is for data that must not stay. But it says so before anything is gone:

```text
would forget: 2 versions of data/survey.csv, 3,412,880 bytes
  Git still names a version of data/survey.csv that goes: robustness, v1-submitted
```

After `--force`, those branches and tags still say which data they had, with its ID and size. The content is gone: `dvn status --lock` shows it as not held, and a command that needs it ends with `forgotten`. Only the tips of branches and tags are looked at. Older commits of Git are expected to name versions that are gone.

## Conflicts

Two branches that change different data files merge by themselves. If Git reports a conflict in `dvn.lock`, decide whose data counts:

```sh
git checkout --theirs -- dvn.lock      # or --ours
dvn checkout --lock
git add dvn.lock
```

Until then every command of dvn stops with `bad-lock` and prints these commands. If the lock was added to Git with the marks of the conflict in it, as `git add -A` does, the two commands would only bring the marks back. dvn then names the commits whose lock is whole, with a command for each: `git checkout 1a2b3c4d5e6f -- dvn.lock`.

This takes the whole lock of one side. To take single files from the other one, run `dvn checkout git:BRANCH -- PATH` and `dvn commit -m "..." -- PATH` afterwards.

After a merge no commit of dvn has all the files together. `dvn commit` makes one, which a tag can name.

## Tags of dvn

People who do not use Git can name a version as well:

```sh
dvn tag submitted                # the data as it is committed now
dvn tag first-draft HEAD~4       # an earlier one
dvn tag                          # list them
dvn diff submitted               # a tag works wherever a revision does
dvn tag --delete first-draft
```

With a lock, a tag without a revision names the commit that has the files of the lock. After `git switch` that is not always the latest one. For the same reason `dvn revert HEAD` is refused if the latest commit belongs to another branch.

A tag is never moved. Delete it first if it should name another commit.
