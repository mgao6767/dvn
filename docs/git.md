# dvn and Git

A Git commit says which code gave a result. With `dvn.lock` it also says which data did, byte for byte, and Git can leave the data files out. Check `git ls-files -- data` first. Git still tracks any files it lists. Review those paths before continuing.

In a Git project with a `data` folder, set up dvn once and save the first data version. Stage any code changes separately by name.

```sh
dvn git on                       # once in each clone. No dvn init is needed before
dvn add data                     # the files that dvn keeps, and Git leaves out
dvn commit -m "Add 2024"         # stores the data, writes dvn.lock and stages it for Git
git add .gitattributes .gitignore dvn.lock
git diff --cached --name-only    # check that no data files are staged
git commit -m "Add 2024"         # code and lock together
```

These are separate examples for a project with a branch called `robustness` and a Git tag called `v1-submitted`.

```sh
git switch robustness            # the data follows
git diff main                    # rows and columns, not two IDs
dvn diff git:v1-submitted        # what changed in the data since that Git tag
dvn checkout git:v1-submitted --into package   # the data of that tag, in a folder of its own
dvn status --lock                # is this the data that the code was committed with?
```

Git carries the code and the lock. A colleague can supply the files separately or get them from a data remote.

## Sharing the data of a Git commit

If you may share the data, make a bare dvn repository once on a drive that both of you can reach. Give it a name in your clone. This `origin` belongs to dvn. Git keeps its own.

```sh
dvn init --bare /shared/paper.dvn
dvn remote add origin /shared/paper.dvn
```

**Check who may read the history.** A push includes earlier versions of the files, even ones that have since been removed, and the authors, dates and messages of the data commits. For a reviewer who may have just one version, use `dvn checkout git:v1-submitted --into package` and share the exported files separately.

After committing the data and code as above, stay on your Git branch and check what will go.

```sh
dvn status --exit-code git:HEAD
dvn log --oneline
dvn push
git push
```

On `main`, `dvn push` updates `main` on the data remote. It sends the commit identified by the working lock and every commit leading to it that the remote lacks. It includes both sides of a merge. Work on an unmerged branch stays on your machine unless you push that branch too. Uncommitted edits to a data file stay there as well. If you copied a lock from another branch, review it and commit it in Git first. A push accepts the branch's own data commit or the lock already committed to that Git branch.

The two pushes are separate. Send the data first so that a colleague who gets the Git commit can already fetch its inputs. If the data push fails, deal with that before sharing the Git commit. Neither Git hooks nor `dvn commit` contact a data remote.

In a new Git clone, your co-author can get the history and check one observation.

```sh
dvn git on
dvn remote add origin /shared/paper.dvn
dvn fetch
dvn checkout --lock
dvn status --exit-code git:HEAD
dvn log --key loan=1004 --columns rate -- data/loans.csv
```

The first two commands are needed once per clone. `dvn fetch` brings the data branches into names such as `origin/main` without changing the working files. A later `git switch --detach v1-submitted` can use the earlier versions already here. `dvn checkout --lock` takes exactly the files named by the lock. It stops if a file is unavailable or it would overwrite unsaved work.

### Review a branch and merge it

Suppose the author ran `git switch -c corrections`, corrected the rates and committed both the data and the lock. To share the branch, the author runs `dvn push` and `git push -u origin corrections`. On `main`, the co-author can inspect the correction before merging it.

```sh
git fetch
dvn fetch
dvn log HEAD..origin/corrections --key loan=1004 --columns rate -- data/loans.csv
dvn diff HEAD...origin/corrections -- data/loans.csv
```

The log shows who changed this rate on the incoming branch. The diff shows the changes to the file since the branches split. If you also corrected a loan on `main`, your own edit stays out of this comparison. Use `dvn log --oneline HEAD...origin/corrections` to see the commits unique to either side.

When the correction is ready, merge it in Git.

```sh
git merge origin/corrections
dvn checkout --lock
dvn status --exit-code git:HEAD
```

Resolve any [conflicts](#conflicts) in Git before continuing. A fast-forward moves the branch to the incoming tip. When both sides have data commits of their own, the merge keeps both histories.

```sh
dvn log --graph --oneline
```

Here is the graph in a fresh clone after both pushes. One author added a fund on `main` while the other corrected a rate on `corrections`.

```text
*   ac7d77f29dc9 (git:main, git:origin/main) Merge corrections
|\
| * 785d4c8f2f53 (git:origin/corrections) Correct the rate on loan 1004
* | 623abd96d8b6 Add fund B
|/
* 2f1000798e25 (git:submitted) Original loans and funds
```

Follow the left line down from the merge to `HEAD^1`, the addition of fund B. The right line leads to `HEAD^2`, the rate correction. The two lines meet at the submission. Once `main` has moved on, `ac7d77f29dc9^2` still names the rate correction in this example.

Run `dvn log --graph` for the authors, dates and file counts. The counts compare the merge with its first parent. To see just the changes to one rate, use `dvn log --graph --key loan=1004 --columns rate -- data/loans.csv`. The change from `49.8` to `4.98` appears once, under the original correction. A merge appears as a separate correction only if it produced a value different from every parent.

To send the result, run `dvn push` and then `git push`. A push that would discard commits stops with `not-fast-forward`. Fetch the data, bring the other Git commits into your branch and review the result before trying again. Use Git to switch branches and merge them. A detached checkout has no current branch to push.

A data remote can also use SSH or a dvn HTTP backend. The address stays in the local dvn configuration. Removing a file from Git or forgetting it locally leaves any copy on the remote intact.

### Corrections saved during a Git merge

A Git merge can join a code change to a data change. If you save two corrections with `dvn commit` before finishing the merge in Git, your co-author can follow both in `dvn log`. When only one side has data changes, the data history stays on one line. A clone that has the final bytes can still lack the commits. Run `dvn fetch` to bring them in.

In 0.8.0 a push could send the final files without the intermediate corrections. An upgrade keeps the ID of an already shared merge.

**Protect missing corrections before the next data commit.** Work in the clone where you saved them. Once a later commit replaces the lock, reflog expiry and garbage collection can remove the only remaining copies. Keep a backup and give the saved history a local tag before continuing.

If `dvn commit` reports `unprotected-corrections`, run the suggested `dvn tag saved-corrections ID` and retry your commit. If the name is taken, choose another unused name. This protects the intermediate saves without changing the published merge. The check needs a merge that dvn can identify from Git and a lock that still names a locally held correction.

1. Run `git show MERGE:dvn.lock` with the Git commit ID of the merge in place of `MERGE`.
2. Copy the ID after `# dvn commit`, if present. Use it in place of `ID` in `dvn log --oneline ID`.
3. If that history contains the correction, keep it locally with `dvn tag saved-corrections ID`. Use the ID of the correction itself with `dvn checkout CORRECTION --output earlier.csv -- loans.csv` to write a separate copy.

The tag protects the corrections in the author's clone. Git-linked projects refuse `dvn push --tags`. Pushing the same merge after upgrading leaves its published history intact. If the original push omitted a correction, ask the author for the exported file. Check the original clone or a backup before running cleanup.

### Projects started before 0.8

Older locks still work for checking and restoring files. They identify the data without saying which commit produced it. Earlier versions could put work from several Git branches into one local history.

1. Back up the old repository. To keep the local history beyond reflog expiry, tag the previous tip before making a new commit. Use `dvn tag before-upgrade main` if the old dvn branch was `main`.
2. On the Git branch you want to share, put the complete files in place and run `dvn status --exit-code git:HEAD`.
3. Run `dvn commit -m "Record the data for this branch"` and commit the updated lock in Git.

The shared history starts there. This keeps private work from other branches out of the first push. File and data IDs stay the same.

## Checking inputs before a run

```sh
dvn status --exit-code git:HEAD && Rscript analysis.R
```

This works in a plain Git clone with the data in place. It reads the lock from the Git commit even if the copy on disk has been edited or deleted. You can use `git:v1-submitted` instead. Only files named by that lock are checked. Keep every input you want checked in the lock.

With just the files and a lock, use `dvn status --exit-code`. It means `dvn status --lock --exit-code`. Both forms check the bytes without needing `--exact`. Exit 0 means all files matched, 1 means a difference or a missing file, and a higher code means the check failed. Stop on any nonzero exit. Use `--json` to record the data ID and the result for each file.

## The lock

```toml
version = 1
# dvn commit 6f341...

["data/funds.dta"]
id = "b07c…"
bytes = 65208320

["data/loans.csv"]
id = "3f9a…"
bytes = 81340211
```

- **The ID follows from the bytes of the file alone.** Two people with the same file have the same ID, without exchanging anything.
- **Equal data has one data ID.** A comment beginning `# dvn commit` records which data commit the files came from. That lets the same files belong to different histories. The comment does not enter the data ID.
- **Git chooses the branch.** `status`, `diff` and `commit` compare with the lock. `HEAD` and `log` follow the history of that checkout. To see a remote branch before switching, use `dvn log origin/BRANCH`.
- **Without the file, nothing is different.** To stop using it, run `dvn git off` and delete `dvn.lock`.

`dvn commit` rewrites the lock and adds it to the index of Git, as `git add dvn.lock` does. So the next `git commit` has it, also if you add nothing yourself, and `git status` lists it under the changes to be committed. `dvn revert` does the same.

- dvn stages `.gitignore` only when its generated rules account for the whole edit. A staged deletion stays staged. If you also edited the file or changed its executable bit, review it with `git diff -- .gitignore` and stage it yourself.
- A later rule or another `.gitignore` in a subdirectory can make a data file visible to Git. When you enable integration or dvn adds rules, a `not-ignored` warning names an exposed file. Review `git ls-files --others --exclude-standard` before staging files in Git.
- Until the Git commit, `git diff --cached` shows the rows that changed. `git diff` alone shows nothing more, because the lock is staged.
- If you want the lock out of the next commit, run `git restore --staged dvn.lock`. Git then says before each commit that the lock is not in it.
- Where Git ignores `dvn.lock`, nothing is added. If Git refuses, the data is committed all the same, and a warning named `not-staged` gives the command.

**After a Git update, check the inputs before committing again.** If a file is behind the lock, `dvn commit` stops with `behind-lock` or `not-held`. With a data remote, run `dvn fetch` first to bring in the missing parent commits. Then run `dvn checkout --lock`. It checks for unsaved changes before replacing files.

If you exchange files by hand, you can commit your own changes by path with `dvn commit -m "..." -- PATH`. The lock keeps the other paths as it received them. A partial copy alone cannot supply a complete branch history to a remote.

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

### When Git brings in a lock

Suppose you staged a dataset with `dvn add`, edited it again and then pulled a co-author's first `dvn.lock` from Git. You now have two versions to keep. While the lock is in place, Git has the index. In 0.6.1 and earlier, even `dvn config user.name NAME` could discard the staged version.

1. Move the incoming `dvn.lock` outside the project for a moment. Leave Git alone until you put it back.
2. Run `dvn status --exact`. If a merge, cherry-pick or rebase is under way, finish it first.
3. Check `dvn diff --staged` and save the staged version with `dvn commit -m "First edit"`. Then check `dvn diff` and save any later edits you want to keep.
4. Put the original `dvn.lock` back and run `dvn status --lock --exact`. This compares your files with your co-author's version without replacing them.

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

`dvn.lock`, `.gitignore` and `.gitattributes` belong in Git. The configuration and the hooks are not part of a clone, so everybody runs `dvn git on` once. Without it, `dvn checkout --lock` does the same by hand.

- A hook that you have already is not changed. dvn prints the line to add to it.
- The hooks never stop Git. They print one line if they did something or if there is something to do.
- Git runs `post-index-change` each time it has written its index, so also after `git add`. The hook ends at once unless Git says that it changed working files, and dvn is started only then. On Windows, where starting the shell of a hook takes some hundredths of a second, this is what `git add` takes longer.
- **A clone that was connected by dvn 0.3.0 or before** has four hooks. Run `dvn git on` there once more to get the fifth.
- A data file that Git already tracks stays in Git until you run `git rm --cached` on it. **Older Git commits still hold it. If you switch to one, Git writes its version over yours without asking,** because the file is ignored now. dvn cannot prevent this. `dvn add` skips such a file and names it, and the hooks name it too. Commit with dvn before you switch.
- **`git clean -x` and `git stash --all` take your data files away,** because Git ignores them. Commit with dvn first: what is not committed is lost. After the stash, dvn puts back at once every file that a commit holds. After `git clean -x`, `dvn checkout --lock` does. Without `-x` they are safe.
- **The history in `.dvn` stays.** Git leaves a folder alone that is a repository of its own, and dvn marks `.dvn` as one: the file `.dvn/.git` points to the small folder `dvn` in Git's own, and a line in `info/exclude` makes Git ignore `.dvn`. Any command of dvn writes them if they are missing, in a new clone or after `git init`, and none asks Git where they are in place. Until one has run in a new Git repository, nothing keeps `git clean -x` from the history, so run `dvn status` once after `git init`. Git itself refuses to work inside `.dvn`. **`git clean -ff`, with the force given twice, deletes the history as well.** So does deleting the folder. Git 2.45 and 2.53 were tested.
- **Another working tree of Git,** from `git worktree add`, has no data. Compare with `dvn status --lock`, or run `dvn init` in it and put the data there. **`git worktree remove` then deletes that data and its history without asking.** `git worktree lock .` makes Git refuse.
- `dvn git off` removes the hooks, configuration and generated data rules from `info/exclude` and `.gitattributes`. It leaves history protection in place. Older versions left the data block in `info/exclude` without a closing comment. For those blocks, dvn removes only rules also found in its block in the current `.gitignore`. If an old rule still hides a file, run `git check-ignore -v -- PATH` to locate it.

> **What others can see.** The lock shows names, sizes and IDs of your data files to everybody who can see the Git repository. An ID does not reveal the content, but whoever has the same file can recognise it.

## Getting the data of a branch

`dvn checkout --lock` puts the files back that the lock names, and the hooks run it for you.

- The hooks use file sizes and times to decide quickly whether anything needs doing. If a script can preserve both, run `dvn status --lock --exact` before using the data. A checkout checks the content of every selected file before it makes any changes.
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

**Content that is not held here.** After `git pull` the lock can name data that a colleague committed on another computer. `status --lock` says that it is not held, and commands that need it end with `not-held`. With a [data remote](#sharing-the-data-of-a-git-commit), run `dvn fetch` and `dvn checkout --lock`. Otherwise copy the file to its place and commit it with dvn. Until then you can commit your own files by naming them.

## Git revisions

`git:REV` stands for the data named by the lock at that Git revision. For example, `git:v1-submitted` uses the Git tag of that name.

```sh
dvn log git:v1-submitted..git:main             # data commits since the submission
dvn show git:v1-submitted                      # the data commit and what it changed
dvn diff git:main                              # the working files with those of main
dvn diff git:v1-submitted git:v2-submitted     # two submissions
dvn show git:main:data/loans.csv
dvn checkout git:v1-submitted --output old.csv -- data/loans.csv
```

`dvn log --oneline` prints Git names with `git:` so you can use them directly. For instance, `dvn log git:origin/corrections` follows the lock on the Git remote-tracking branch. `dvn log origin/corrections` follows the data branch fetched by dvn. The two can differ between pushes. A correction merged into `main` can be in its history even if the data branch was never pushed separately.

Git resolves the entire name after `git:`. For example, `git:HEAD~1` steps back one Git commit. If the latest Git commit changed only code, `git:HEAD~1` and `git:HEAD` use the same data. Use `HEAD~1` without the prefix to step back one data commit. Reading a history requires the data commits. Fetch them with `dvn fetch`. An [older lock](#projects-started-before-08) can supply files without identifying a data commit.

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

`dvn forget` takes old versions of a file out of the history for good. Local data branch tips keep their files. Git tags and other Git references can still name a version that would be forgotten. The preview names them before anything is gone.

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

Until then commands that need the lock stop with `bad-lock` and print these commands. If the lock was added to Git with the marks of the conflict in it, as `git add -A` does, the two commands would only bring the marks back. dvn then names the commits whose lock is whole, with a command for each: `git checkout 1a2b3c4d5e6f -- dvn.lock`.

This takes the whole lock of one side. To take single files from the other one, run `dvn checkout git:BRANCH -- PATH` and `dvn commit -m "..." -- PATH` afterwards.

Once all conflicts are resolved, finish the merge with `git merge --continue`. Check `dvn status --exit-code git:HEAD` and `dvn log --oneline`. The data merge keeps both histories even when you took one side's entire lock. You do not need an extra `dvn commit` to record a clean Git merge.

## Tags of dvn

People who do not use Git can name a version as well:

```sh
dvn tag submitted                # the data as it is committed now
dvn tag first-draft HEAD~4       # an earlier one
dvn tag                          # list them
dvn diff submitted               # a tag works wherever a revision does
dvn tag --delete first-draft
```

With a lock, `dvn tag NAME` names the current data commit. `dvn revert HEAD` can undo the tip of that branch. Switch and merge in Git. `dvn switch`, `dvn branch NAME` and `dvn checkout NAME` for a branch answer with `follows-git`. `dvn checkout REV` puts the files of a commit in place.

A tag is never moved. Delete it first if it should name another commit.
