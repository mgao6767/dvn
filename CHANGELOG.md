# Changes

dvn follows [semantic versioning](https://semver.org). Before 1.0, a minor version may add a repository format or change [the interface](docs/interface.md). New versions keep reading the older formats.

Up to 0.3.0 the program was called rdv. This file uses the name dvn throughout: where it says `dvn` for 0.3.0 or before, the command of that release was `rdv`, its folder `.rdv`, its lock `rdv.lock` and its variables `RDV_...`.

## Unreleased

What the design left for later is here: **`dvn commit --amend`, `dvn reflog`, `dvn cherry-pick`, `dvn rebase` and `dvn stash`**, each with the words and the options of Git. They rest on the merge by file: nothing is ever written into a file that both sides changed, so a cherry-pick or a rebase stops at such a file as a merge does, and a stash that meets one applies nothing.

- **`dvn commit --amend`** replaces the last commit by a new one with what is staged, or with `-a` every tracked file as it is. Without `-m` it keeps the message. The commit keeps who made it and gets a new time. The one that it replaces stays in the repository while the reflog names it.
- **`dvn reflog`** lists where `HEAD` was, the newest first: every commit, switch, reset, merge, cherry-pick, rebase and revert. `HEAD@{N}` and `@{N}` are revisions, so `dvn reset --hard HEAD@{1}` undoes the last move. A commit that no branch leads to any more is kept, by `gc` too, while an entry names it. `dvn gc` lets entries go after 90 days, or after 30 if the branch does not come from their commit, as Git does, and `dvn reflog expire --expire=now --all` lets all of them go at once. The reflog is the file `.dvn/logs/HEAD`, which earlier versions pass over. A repository that follows Git keeps none.
- **`dvn cherry-pick COMMIT...`** applies what commits changed, each as a new commit after `HEAD` with the message and the author of its commit. `A..B` names the commits that lead to B and not to A. A commit whose changes are here already is passed over. A commit with two parents is refused.
- **`dvn rebase [--onto NEWBASE] [UPSTREAM [BRANCH]]`** puts the commits of the branch after another commit and then moves the branch to the last of them. Without UPSTREAM it is the branch that this one follows. Until the end the branch names its old commits, so `--abort` is always a way back, and afterwards the reflog is. Merges are left out, as in Git: what they brought in is applied commit by commit.
- **A cherry-pick or a rebase that meets a file changed on both sides stops there** with exit code 1. `dvn status` says how far it is and lists the file as unmerged, `dvn diff --theirs` and `dvn restore --theirs` work as in a merge, `dvn add PATH` settles it, and then `--continue` goes on, `--skip` passes over the commit, and `--abort` goes back to the start. Each step is one state of the repository, so a crash between two commits leaves a sequence that goes on or back. While one is open, a switch, a merge, a reset, a stash and another sequence stop with `cherry-pick-in-progress` or `rebase-in-progress`.
- **`dvn stash`** puts aside what the index and the tracked files hold beside the last commit, and makes both what the commit has. `-u` takes the files that are not tracked as well, and `-m` gives the entry a message. `list`, `show`, `apply`, `pop`, `drop`, `clear` and `branch NAME` are as in Git, and an entry is `stash@{N}` or N. An entry is brought back by file. If a file changed in the entry and in the commits since, nothing is applied and the answer is `conflict`: `dvn stash branch NAME` goes on where the entry was made. Entries are commits that the state names, so `gc` keeps them and `fsck` reads them.
- With `dvn git on` all five answer `follows-git`: Git has the commits and their order there, and the data follows.
- **The state has two new parts**, 5 for a sequence that is under way and 6 for the stash. 0.5.0 refuses a repository while it has one of them, as it refuses any repository with more than the branch `main`.
- `dvn status --json` has `sequence`, `applied`, `left` and `stopped` on its last line while a cherry-pick or a rebase is open, and `dvn commit --json` has `amended` with the commit that was replaced.
- New names of errors: `cherry-pick-in-progress`, `rebase-in-progress`, `no-cherry-pick`, `no-rebase`.
- The hint after leaving a commit on no branch now ends `dvn gc removes it once the reflog lets it go`, and `dvn gc` says how many commits only the reflog keeps, with `held_commits` in its `--json` answer.
- Not built: `rebase -i`, `pull --rebase`, a reflog for each branch, and `stash -p`.

dvn takes the model of Git, one step at a time. The fourth step is other repositories. **`dvn clone`, `dvn fetch`, `dvn pull` and `dvn push` take commits from one repository to another**, with the words and the defaults of Git: the remote `origin`, and for each branch the branch that it follows. A remote is a repository in a folder that this computer reaches, on its own disk or on a network drive, given by its path or by `file://` and the path, or a repository on another machine that `ssh` reaches. Nothing travels by itself, and there is still no server to run.

- **`dvn init --bare DIR`** makes a repository without working files, for several people to push to. It is the folder that `.dvn` is elsewhere, by itself. `status`, `add`, `commit` and whatever else needs working files answer `bare-repository` there. `log`, `branch`, `tag`, `fsck`, `gc`, `forget` and the exports of `checkout` work. `dvn init DIR` now takes a folder as well.
- **`dvn clone PATH [DIR]`** makes a repository from another one, with the profile and the storage of its source, every commit of its branches, and the files of the branch that the source is on. The clone knows the source as `origin` and its branch follows the one there. `--bare` makes a clone without working files that has the branches of the source as its own.
- **`dvn fetch [REMOTE]`** copies the commits that are missing with their files, checks every chunk against its ID, and then moves `REMOTE/BRANCH` for all branches in one step. No working file and no branch of yours changes. It also brings the tags of those commits whose names are free here. `--all` fetches from every remote, and `--prune` drops the names of branches that are gone there.
- **`dvn pull`** fetches and merges the branch that yours follows, as `dvn merge` does, and never rebases. `--ff-only` refuses unless the branch can move forward. A file that both sides changed is unmerged as in any merge, the exit code is 1, and the commit of the merge has the message of Git, `Merge remote-tracking branch 'origin/main'`.
- **`dvn push`** takes the writer lock of the other repository, copies what it lacks, and moves its branch only forward. If the branch there has commits that are not here, the push stops with `not-fast-forward`, and `--force` moves it all the same. `-u` lets the branch follow the one that it is pushed to, `--tags` sends every tag, and `--delete` removes the branch there. A branch that the other repository has its working files on is not moved: `branch-in-use`.
- **`dvn remote`** lists the remotes, `-v` with their addresses. `add NAME PATH`, `remove`, `rename` and `set-url` change them. A path is kept in full, so it means the same in every folder. Git keeps a relative path as it was typed.
- **A remote can be on another machine**, as `ssh://[USER@]HOST[:PORT]/PATH` or `[USER@]HOST:PATH`, the two forms of Git. For the length of one command, `ssh` starts a second dvn on the other machine and the two talk, so the other machine needs dvn and an account that you can log in to, and nothing else: no service runs and no port is opened. Clone, fetch, pull and push do the same as between two folders, with the same checks and the same answers, and a connection that breaks leaves both repositories whole. The side that receives asks for what it lacks, files every record under the ID of the bytes that came, and reads every chunk back before its pack has a name. A small change to a large file travels as the small record that it is stored as. What `ssh` starts there has the two names of Git: `dvn upload-pack PATH` for a fetch or a clone, which only reads, and `dvn receive-pack PATH` for a push. So a key that the other machine binds to `dvn upload-pack PATH` can fetch and cannot push: `read-only`. `DVN_SSH_COMMAND` gives the `ssh` command with its options, such as `ssh -i KEYFILE`, as `GIT_SSH_COMMAND` does for Git, and `DVN_SSH` names another program alone. `DVN_REMOTE_DVN` names the program on the other machine if it is not `dvn` on the path there. [docs/protocol.md](docs/protocol.md) has every byte, as version 1 of a protocol that later versions keep speaking, and a test pins one of each message.
- **`dvn branch -u REMOTE/BRANCH [NAME]`** lets a branch follow a branch of a remote that a fetch or a push has seen, and `--unset-upstream` ends that, as in Git. `dvn remote get-url NAME` shows an address, and `dvn remote rm` is `remove`.
- **`dvn config user.name` and `user.email`** set who makes the commits of this repository, `--unset` takes that away, and `--list` shows every setting under the name that Git has for it. `DVN_AUTHOR` comes first, then the variables of Git, then this, then the configuration of Git, as before.
- **`dvn status` says how the branch stands to the one that it follows**: up to date, ahead, behind, or both. With `--json` the last line has `upstream`, `ahead` and `behind`, once that branch was seen.
- **Repositories exchange commits only if they were made with the same `--profile` and `--storage`.** Otherwise the same file has other records in each, and the answer is `other-format`. A clone is always like its source.
- **A copy that is interrupted harms nothing.** Chunks, lists and commits arrive first and are named by nothing. One step then names them, and whatever stopped before it is removed by `dvn gc`. The same command again completes the copy.
- **What `dvn forget` took out does not come back.** Of a file whose content was forgotten in the receiving repository, only the record of its size travels, and a pull that needs the content stops with `forgotten`. Content that the sender has forgotten is forgotten in the receiver too. The one exception is a push of a branch whose last commit holds the content again: what a branch names is whole. For the same reason `dvn branch NAME REV` and `dvn reset REV` now refuse a commit whose files were forgotten, where they made a name for content that was not there.
- **The settings are in the state.** Remotes, what follows what, who commits and whether the repository is bare are part 4 of the state, so they change in the same step as the names. The header says `refs-v1` while there are any, and 0.5.0 then refuses the repository.
- With `dvn git on`, `remote`, `fetch`, `pull` and `push` answer `follows-git`: the branches are those of Git there. `clone` and `fetch` can still take the history from such a repository.
- New names of errors: `bare-repository`, `other-format`, `no-upstream`, `unknown-remote`, `remote-exists`, `unknown-key`, and with exit code 5 `ssh-not-found`, `read-only` and `remote-failed`: the connection ended, or the other end does not answer as dvn. An error that the other machine met comes with its own name and code, and its message starts with `the other repository says:`.

A check of every command against the design and against Git found three that were not as they should be, and they are now:

- **`dvn show REV` shows a commit and what it changed**: the commit as `dvn log` has it, and then the rows and columns that differ from the commit before it, as `dvn diff` shows them. The first commit is compared with no files. A file of that name on the disk comes first, so `dvn show FILE` and `dvn show REV:PATH` are as before. `--limit`, `--columns`, `--full`, `--width` and `--json` work for a commit, and with `--json` the `commit` line comes before the lines of `diff`.
- **`dvn commit -m MESSAGE PATH...` takes the names of files without `--` before them**, as in Git. With `--` it works as before.
- **`dvn branch -u`**, above.

The program now does its work with the same 16 MiB of stack on every system. On Windows the first thread has 1 MiB, and a build without optimisation ran out of it.

The third step was the merge. **`dvn merge NAME` brings the commits of another branch into this one**, as in Git, with one difference that the data asks for: files are merged whole, by their IDs, and nothing is ever written into a file that both sides changed. Such a file stays as this branch has it, and the repository keeps its three sides until you have said what it is to be. With `dvn git on` nothing changes: Git merges the branches, and `dvn.lock` with them.

- **`dvn merge NAME`** moves the branch forward if it can. Otherwise it takes each file from the side that changed it and makes a commit with two parents, with the message that Git writes, `Merge branch 'NAME'`, or the one after `-m`. `--ff-only` refuses unless the branch can move forward, with `not-fast-forward`, and `--no-ff` makes the commit also where it could. A working file with changes that the merge would replace stops it before anything is done, and so do staged files.
- **A file that both sides changed is unmerged.** The merge then stops with exit code 1 and lists such files, and no commit is made. `dvn status` lists them under `unmerged:`, and `status -s` with the letters of Git: `UU`, `AA`, `DU`, `UD`. `dvn diff --theirs`, `--ours` and `--base` compare the working file with one side, and plain `dvn diff` names the unmerged files and counts them as different. `dvn restore --theirs PATH` or `--ours` makes the working file what one side has.
- **`dvn add PATH` settles an unmerged file as it is now, and `dvn rm PATH` as removed.** Only the name of the file itself does that: `dvn add .`, `-A` and `-u` leave it unmerged, because nothing in the file shows that it is. For the same reason `dvn commit -a` stops at unmerged files, where Git would take them as they are. Both stop with `unmerged`.
- **`dvn merge --continue`** makes the commit once every file is settled, and so does `dvn commit -m`. **`dvn merge --abort`** puts the files that the merge changed back as the last commit has them and leaves every other file alone, staged or not.
- **While a merge is open** `switch`, `checkout NAME`, `revert`, another `merge`, `reset --soft`, `dvn git on` and a commit of named files stop with `merge-in-progress`. `reset --hard` and `reset` end it.
- **A merge that is interrupted is whole or not begun.** The working files, the index and the open merge are published by the one step that a checkout uses, and the next command finishes or undoes it.
- **Several common ancestors.** If the two commits have more than one best common ancestor, a file counts as unchanged on a side only if all of them have what that side has. Otherwise it is unmerged: dvn may ask about a file that Git would have merged, and never merges one that Git would have asked about.
- **`dvn log` shows a merge** with `merge of:` and both parents, and `--json` with `merged`, the commits after the first parent. The counts of a merge are those against its first parent. `REV^2` is the second parent of a commit. Where two lines were merged, the log lists each commit before its parents and the newest first.
- **`dvn revert` refuses a commit with two parents**, as Git does without `-m`.
- **The header says `merge-v1`** once the repository holds a commit with two parents, and keeps it. The step before this one, which no released version has, refuses such a repository by that name.
- `dvn status --json` has `unmerged` lines with `path` and `how`, and `merging` and `unmerged` at its end while a merge is open. `dvn add --json` has `settled` if it settled a file.
- New names of errors: `unmerged`, `merge-in-progress`, `no-merge`, `not-fast-forward`, `unrelated-histories`. Exit code 1 now also means a merge that stopped at unmerged files.

The second step was the index. **Without `dvn git on`, `add`, `commit`, plain `diff` and `status` now do what they do in Git**, and this changes what three commands did up to 0.5.0: `dvn add` stores and stages what a file holds, where it only began to track the file. `dvn commit -m` records what is staged, where it took every tracked file: that is `dvn commit -a -m` now, and a commit with nothing staged while files changed stops with `nothing-staged` and names both ways on. Plain `dvn diff` compares the working files with what is staged, which is the last commit as long as nothing is staged. With `dvn git on` nothing changes: Git has the index of the project, `add` tracks, and `commit` takes every tracked file.

- **`dvn add PATH...` stages.** It stores what the files hold now, so the commit after it reads nothing and stores nothing more. `dvn add .` takes a folder, `-A` every file of the repository with the tracked files that are gone, which are staged as removed, and `-u` only files that are tracked already. Its answer lists the files as `added`, `modified` or `removed`, and with `--json` its last line has `staged`, `unchanged`, `skipped` and `stored_bytes` in place of `files` and `already_tracked`.
- **`dvn commit -m` takes what is staged**, `dvn commit -a -m` every tracked file as it is now, and `dvn commit -m ... -- PATH` only the named files, as before. As in Git, `-a` and a commit of named files leave out a tracked file that is gone: up to 0.5.0 that stopped the commit with `file-not-found`.
- **`dvn status` shows the branch, what is staged, what is not, and what is not tracked.** The text has a section for each, where it had one list under `pending:`. `-s` prints the two letters of `git status -s` before each file. With `--json` every file keeps `path` and `state`, and has `staged` and `unstaged` where that applies. Files that are not tracked are new lines of the type `untracked`, and the last line also has `branch`, `head`, `staged`, `unstaged` and `untracked`. `files`, `pending` and `clean` are as before.
- **`.dvnignore`** names the files that `status` and `dvn add` of a folder pass over, in the syntax of `.gitignore`, in any folder. A file that it leaves out is staged by its name only with `dvn add -f`, and the error without it is `ignored`. A tracked file is never left out.
- **`dvn diff --staged`**, or `--cached`, shows what the next commit changes, and with a revision what is staged against that commit. `dvn diff HEAD` compares the working files with the last commit, staged or not. `dvn diff A..B` is `dvn diff A B`.
- **`dvn restore`** makes working files what is staged, and `--source REV` what a commit has. Without a lock it then leaves the index alone. `--staged` makes the index what the commit has and leaves the working files, which takes a file out of the next commit, and `--staged --worktree` does both.
- **`dvn reset`**, as in Git: `--soft REV` moves the branch and leaves what was committed since staged, `--mixed`, which is the default, also makes the index that of the commit, and `--hard` the working files too. `dvn reset [REV] -- PATH` changes only the index. A commit that no name leads to afterwards is named with the command that keeps it, as dvn has no reflog.
- **`dvn rm PATH` deletes the file and stages that.** It stops, with `pending-changes`, at a file that holds content which no commit has, unless `-f` is given, and takes a folder with `-r`. `dvn rm --cached` leaves the file and stops tracking it, as before, and `--cached` is no longer required.
- **`dvn checkout REV -- PATH` and `dvn revert` keep the index in step.** A file that `checkout` takes from a commit is staged as that, as in Git, so a commit after it records it. A file with staged content that no commit has counts as changed: `checkout` and `switch` stop at it without `--force`.
- **`dvn fsck` is the new name of `dvn verify`, and `dvn diff --no-index OLD NEW` of `--files`.** The old spellings work for one more version and are no longer in the help.
- **Staged content is kept and checked.** `gc` does not remove it, `fsck` reads it, and `forget` treats it like the content of the last commit.
- **0.5.0 reads the repository whenever it can.** While files are staged or there is more than the branch `main`, the header says `refs-v1` and 0.5.0 refuses the repository. Once nothing is staged and `main` is the only name, the header is the old one again.
- `dvn git on` stops with `pending-changes` while files are staged, since the index is that of Git from then on.
- New names of errors: `nothing-staged`, `ignored`.

The first step was the names: branches and `HEAD`. A repository of 0.5.0 opens as it is, with its commits on the branch `main`. It stays readable for 0.5.0 until it gets a second branch or `HEAD` leaves `main` for a commit. Then its header says `refs-v1`, dvn says so once, and 0.5.0 and before refuse it. With `dvn git on` nothing changes: the branches of Git say which data is in place, and dvn keeps one line of commits.

- **Branches.** `dvn branch` lists them, `dvn branch NAME [REV]` makes one, `-d` deletes one that `HEAD` leads to and `-D` any, and `-m [OLD] NEW` renames one. A name is as in Git, but only of `A-Z a-z 0-9 . _ -` in parts that `/` separates, and a branch and a tag cannot have the same name. Branches and `HEAD` are stored in the state, which one replacement of a file publishes, so any number of names move together or not at all.
- **`dvn switch NAME`** goes to a branch and puts its files in place, `-c NAME [REV]` makes the branch first, and `--detach [REV]` goes to a commit on no branch. As in Git, a file that is the same in both commits stays with its changes, and a file that differs must have none: the switch stops with `pending-changes` and loses nothing. `--discard-changes` makes every tracked file what the commit has. A switch is safe to interrupt at every step, like a checkout. When it leaves a commit that no branch and no tag leads to, it says so, with the command that keeps it: `dvn gc` removes such commits.
- **`dvn checkout` is the one of Git. This changes what `dvn checkout REV` does.** `checkout NAME` goes to a branch, `checkout REV` to a commit on no branch, and `checkout -b NAME [REV]` makes a branch and goes to it. Up to 0.5.0, `checkout REV` put all files of the commit in place and left `HEAD` alone: that is now `dvn checkout REV -- .` or `dvn restore --source REV .`. `checkout REV -- PATH`, `--output`, `--into` and `--lock` are as before, a path may be a folder, and `checkout -- PATH` without a revision takes `HEAD`. With `dvn.lock`, `checkout REV` puts the files of the commit in place as before.
- **`dvn restore [--source REV] PATH...`** makes files, or all files in a folder, what a commit has, whatever they hold now. A file that the commit does not have is removed and no longer tracked.
- **Revisions name branches.** Wherever a revision stands, a branch works, and `main~2`, `v1^` and `HEAD~1^` go back from any name. A tag comes before a branch of the same name. The start of an ID finds every commit that is stored, also one that no name leads to any more.
- **`dvn log REV` and `dvn log A..B`** list the commits that lead to a revision, or those that lead to B and not to A. `--oneline` prints one line for each. A commit shows the branches at it after `on:`, and `--json` has them as `branches` and `head`. `-n N` is the limit: `--limit` still works and is no longer in the help.
- **`dvn revert COMMIT` undoes any commit**, not only the latest. Each file that the commit changed goes back to what it was before, and the rest stays. A file that was changed again since then is not guessed at: the error is `conflict`, and nothing changes. The answer has `undone` then. If nothing is left to undo, the error is `nothing-to-undo`.
- **`dvn tag -d NAME` and `dvn tag -l`**, as in Git. `--delete` works as before. A tag now keeps its commit and those before it, like a branch: 0.5.0 took a tag for unreadable if its commit was not before `HEAD`.
- **`verify`, `gc` and `forget` go by every name.** What a branch or a tag leads to is checked and kept. `forget` keeps the content that the commit of `HEAD` or of any branch still holds, where it kept that of the last commit.
- **A repository of a later dvn is refused by what it needs.** The error is `newer-repository`, with the name of the capability from the header, where it was `damaged-data`.
- New names of errors: `bad-name`, `follows-git`, `nothing-to-undo`, `branch-exists`, `branch-in-use`, `not-merged`, `newer-repository`.

- **The memory limit holds on machines with many processors.** On Linux and macOS, `status`, `diff` and `commit` under a small `--memory` could take more than the limit the more threads they ran, because the heap kept freed chunk buffers for each thread: 44 MB with 16 threads under a limit of 32 MiB in one measurement, 19 MB now. The buffers of the pool now come straight from the system and go straight back.
- **Stata files of versions 102 to 111.** `diff`, `show` and the table ID read the files of Stata 1 to 7, and such a file is stored by its columns. They have one missing value, the largest number of each type, where later versions have 27; up to version 105 that of a double is 2 to the power of 333. 0.5.0 took them for no table.
- **A Stata or transport file of fewer than 288 bytes is read.** `diff` and `show` took so small a file for no table, because the header of a SAS file was looked for first and found too short.
- **SAS transport files of version 8.** `diff`, `show` and the table ID read them like those of version 5, with their names of up to 32 bytes. Such a file counts its rows, so rows of nothing but blanks at its end are rows. A format whose name is too long for its place in the header is found where version 8 puts it, and decides whether a number is a date. 0.5.0 named such a file as one it does not read.
- **Columns of a transport file are read in their order.** The header also gives every column a place in the row, and some files of SAS give other places than where the values are. SAS and other readers go by the order, and so does dvn now: 0.5.0 took such a file for no table.
- **Rows that SAS marks as deleted are left out.** SAS leaves such a row in the file and sets a bit for it. `show`, `diff` and the table ID now read those bits and take the rows that are left, as SAS and other readers do: the rows have the numbers that SAS gives them, and the file has a table ID. 0.5.0 showed the deleted rows as well and said so. That still happens where the bits cannot be read: in a compressed file, or if they are not as many as the header counts.

## 0.5.0 (2026-12-25)

SAS transport files and older Stata files are read, a table has an ID of its own, and the readers were checked against files that Stata, SAS and SPSS wrote themselves. Repositories of 0.4.0 are read as they are. A lock with table IDs is not read by 0.4.0.

- **A table ID, experimental.** `dvn show FILE --table-id` gives an ID of the column names and the values of a table, and of nothing else. The same table has the same ID as a Stata, SAS, SPSS, R, Parquet or Feather file, sorted in any way and with its columns in any order. Tables with one ID are the same. The same data can get two IDs where a format writes a value another way: text files are read as text, so `6.0` in a CSV file is not the number 6. A table with values that dvn does not read gets no ID but the error `no-table-id`. [FORMAT.md](FORMAT.md#table-ids) defines the ID under the name `t1`.
- **Table IDs in the lock, experimental.** `dvn git on --table-ids` lets `dvn.lock` keep the table ID of each file. `dvn status --lock` then says `the same table` for a file whose bytes differ from the lock while its columns and values do not, as after a sort or after Stata saved it again, also for a reader who has only the lock and the files. With `--json` each file has `same_table`. Such a lock has `version = 2`, so everybody who has it keeps the IDs, and dvn 0.4.0 and before refuse it and say so. A merge with a branch that has no table IDs gives no conflict. `--no-table-ids` writes the lock as before. Without the option nothing changes.
- **SAS transport files (`xpt`).** `diff`, `show` and the table ID read version 5 with one table in the file, which is what NHANES, the CDC and the FDA publish, and such a file is stored by its columns. Its numbers are those of IBM mainframes, with the missing values `.`, `._` and `.A` to `.Z`. No header says whether a second table follows the first, so `diff` and `show` read the file to its end once to see that none does: a file with several tables, or of version 8, is stored like any file and named as what it is. The format is `xpt` with `--json`. Checked against pyreadstat with 7 written files and 9 that SAS and others wrote.
- **The readers are checked with files that Stata, SAS and SPSS wrote themselves.** The check below also takes the sample files that the R packages foreign and haven bring along, and with `--native DIR` any folder of such files. The test files of pandas, pyreadstat and haven were compared once: 164 files with 944,536 cells, and every cell agrees. It found the next three points.
- **Stata files of version 113**, which Stata 8 and 9 wrote and `saveold` after them, are read by `diff` and `show` and stored as tables. Older ones are still shown as no table.
- A text of a SAS or SPSS file that is filled up with zero bytes in place of blanks is given to a program without them, as it was shown to a person and as SAS and other readers take it. `--json` gave the zeros, so such a value differed from the same value of another file.
- `show --json` of a SAS file with rows that are marked as deleted says so in the `notes` of its first line. Only a person was told. dvn now takes it from the header, which counts such rows, and so before a page is read: such a file has no table ID from the start.
- The table ID is worked out on all threads.
- A lock that a later dvn wrote is refused with the advice to install that version, and no longer with the advice for a conflict.
- A test copies a history as a sync service may, partly of one moment and partly of a later one, 120 times. Every version comes back as it was committed or with an error, and a history that `verify` finds whole gives every version that its log lists.
- Numbers of 32 bits in Feather files are shown as in Parquet and Stata files: `0.1` and not `0.10000000149011612`.
- A sheet of a workbook without a row of names has `"name":null` for its columns with `--json`, as the interface says. It had their numbers as names.
- **The readers are checked against other programs.** A script writes files of every format with pandas, pyarrow, pyreadstat, pyreadr, openpyxl, XlsxWriter, xlwt and R, and compares every cell that `dvn show` gives with what the library reads: 1.7 million cells in 136 files. It also checks that one table has one table ID in every format. It runs on GitHub with a short fuzzing whenever a reader changes.
- A moment before 1970 with a fraction of a second, in a year that has no four digits, was shown two seconds off for Feather files. The check above found it.
- **`diff --key-numbers`** reads the values of a key as numbers, so that `007`, `7` and `7.0` are one key. No digit is lost, however long the number is.
- **`init` warns in a synced folder.** In a folder of Dropbox, OneDrive, iCloud Drive, Google Drive, Box, Nextcloud, ownCloud or Syncthing, a warning named `synced-folder` says what such a service can do to a history. dvn is not tested there.
- **A lock with conflict marks always has a way out.** When such a lock was the only one that Git ever had, the error named no command. It now says to remove the lock with Git and to run `dvn git on`, which writes it again from the last commit of dvn.
- **`pip install dvn` and `brew install mgao6767/dvn/dvn`.** dvn 0.4.0 is on PyPI, and a Homebrew tap has its formula.
- The winget manifest of a release follows the 1.28.0 schema, and the wheels of a release can be sent to PyPI afterwards.

## 0.4.0 (2026-12-25)

**rdv is now dvn**, for data versioning. The old name was awkward to type. The command is `dvn`, the hidden folder `.dvn`, the lock `dvn.lock`, the variables `DVN_THREADS`, `DVN_MEMORY` and so on, and the project is at <https://github.com/mgao6767/dvn>. The stored format is the same, so a project of rdv keeps its whole history. To move one over:

1. If the project is connected to Git, run `rdv git off` in it with the old program.
2. Rename the folder `.rdv` to `.dvn`, and the file `rdv.lock` to `dvn.lock` if there is one.
3. In `.gitignore` and `.gitattributes`, write `dvn` for `rdv` in the lines that rdv added.
4. Install dvn, remove the program `rdv`, and run `dvn git on` if the project was connected.

In a project that still has `.rdv`, dvn says so and starts nothing beside it.

Closer to Git. In a clone that is connected already, run `dvn git on` once more. A repository whose commits say who made them needs this version or a later one: dvn 0.3.0 and before do not open it.

New:

- **The data follows more of Git.** After `git reset --hard`, `git stash`, `git stash pop`, `git cherry-pick`, `git revert` and each step of a rebase, the data files are those that the lock names, as after `git switch`. `dvn git on` sets up the hook `post-index-change` for it, which needs Git 2.22 or later.
- **`dvn commit` stages the lock.** It adds `dvn.lock` to the index of Git, so the next `git commit` has it without `git add`. `.gitignore` goes along if only lines of dvn are new in it. `dvn revert` does the same. With `--json`, a `staged` line names each file.
- **A folder with the data of a version:** `dvn checkout git:v1-submitted --into package` writes every data file of that Git tag below a new folder, for a replication package. It replaces nothing.
- **`dvn forget` knows the branches of Git.** Before it takes a version out, it lists the branches and tags whose lock still names it.
- **`dvn log` names the branches and tags of Git** beside the commit that has their data. With `--json` the commit has them in `git`.
- **Commits say who made them.** dvn takes the name and the address that Git would take, from `GIT_AUTHOR_NAME`, `GIT_AUTHOR_EMAIL`, `user.name` and `user.email`, so nothing has to be set up. `DVN_AUTHOR="Name <email>"` says another, and `DVN_AUTHOR=` nobody. `dvn log` shows them, and with `--json` a commit has `author` and `email`.
- **Commits say which code they were made with:** the ID of the Git commit that was checked out, as `code` in `dvn log`.
- **`dvn git on` is the one command to start with.** It starts the repository of dvn if there is none. In a clone, it takes every data file that is exactly what the lock names into the history, so a co-author has nothing to do by hand.
- In a Git repository, `dvn init` names the next step, `dvn git on`.
- **A data ID for citing.** Each commit has an ID of its files alone, which follows from their names and contents and from nothing else: not from when, by whom or in which history they were committed. `dvn log` and `dvn status --lock` show it, the second also without a repository, so a reader of a paper can check that their files are the cited data. `data:ID` works wherever a revision goes, as in `dvn checkout data:4f2a9c1e --into package`.
- **Binary workbooks of Excel** (`.xlsb`) are read by `diff` and `show` as the other workbooks are.
- **Feather files.** `diff` and `show` read Feather files of version 2 (Arrow files), packed or not, with categories, dates, times, decimals and integers of 64 bits in full.
- **SPSS files.** `diff` and `show` read `.sav` and `.zsav` files, in each way that SPSS packs their rows, with long names, texts of any length, dates and missing values.
- **A promise about stored repositories.** Every release reads the repositories that the releases before it wrote. [What stays stable](docs/interface.md#what-stays-stable) says so.
- **Packages.** A release has a wheel for each platform, which `pip install` puts into a Python environment as the command `dvn`, and a Homebrew formula and a winget manifest for it.

Changed:

- **A row that went and a row that came.** In SAS, Stata, SPSS, R, Parquet, Feather and Excel files with as many rows as before, `diff` read a removed row and an added one as rows that changed in place, where that reported fewer values. A row that both versions hold in full now counts as the same row, as a line of text always did.
- Wording: `verify` says `1 commit`, `1 version of a file` and `1 chunk`, a list says `0 of 1 change shown`, and `checkout --output` writes the number of bytes with its thousands apart, as `--into` does.
- After `dvn commit`, `git diff` shows nothing for the lock, because it is staged. `git diff --cached` shows the rows.
- After `git stash --all`, the data files that a commit holds are back at once.
- `dvn git on` in a Git repository without dvn starts one, where it answered `not-a-repository` before.
- New repositories say in their format that commits may have notes, and an older one says so from its first commit with an author. Its data and its history stay as they are.

## 0.3.0 (2026-12-25)

More kinds of tables, rows compared by a key, and data that can be taken out of the history. Repositories stay as they are. One that `forget` was used on needs this version or a later one: an older one reports the forgotten versions as damaged.

New:

- **R files.** `diff` and `show` read the data frames, tibbles and data tables that `saveRDS` writes, packed or not. Changed types, factor levels and labels are named. With `saveRDS(..., compress = FALSE)`, new versions stay small.
- **Excel workbooks.** `diff` and `show` read the sheets of `.xlsx`, `.xlsm` and `.xls` files: `dvn diff --sheet NAME`, and without it the first sheet. Values are taken as they are stored, not as they are formatted, and `diff` names the other sheets that differ. A workbook of today and one of before 2007 are compared with each other as well. Binary workbooks (`.xlsb`) and those with a password are not read.
- **Rows in another order:** `diff --key loan,year` pairs rows by the values of these columns, wherever they stand, and says so if they do not tell all rows apart.
- **Renamed columns:** `diff --rename OLD NEW` compares a column under two names.
- **Rounding:** `diff --tolerance 0.001` takes numbers this close for equal, and gives the largest difference in each column.
- Lists of columns take any name: one with a comma goes between double quotes, `--columns 'loan,"rate, adjusted"'`. An unknown name is answered with a similar one if there is one.
- **`git clean -x` and `git stash --all` leave the history alone.** In a Git repository, dvn marks `.dvn` as a folder that Git keeps its hands off. Before, both commands deleted or moved every version of the data. [How it works](docs/git.md)
- **Data that must be destroyed:** `dvn forget --force -- PATH` takes every version that the last commit does not hold out of the history, for a licence that ended or a person who asked to be removed. Commits keep their IDs and say what was there. Without `--force` it lists what would go.
- On a Mac with a processor of Apple, the built-in drive counts as an SSD without `--drive ssd`, which makes first commits faster there.
- The files of a release carry a signed statement of where they were built: `gh attestation verify FILE --repo mgao6767/dvn`.

Fixed:

- A repository whose empty folders were lost, as after `git stash --all` or a copy by a program that leaves them out, was called damaged. dvn now makes them again.
- After a merge conflict in `dvn.lock` that was added to Git with its marks, by `git add -A` for example, dvn kept advising two commands that changed nothing. It now names the commits whose lock is whole.
- Commits to a hard disk, or to any drive on a Mac without `--drive ssd`, took several MiB more than planned and could exceed a `--memory` near the least of 32 MiB. They now join what they write in a buffer that never grows.

## 0.2.1 (2026-12-24)

An interface that people, scripts and AI agents can rely on. [What stays the same, and all fields of `--json`](https://github.com/mgao6767/dvn/blob/main/docs/interface.md). Repositories stay as they are: 0.1.0 and 0.2.1 read each other's. 0.2.0 was not released.

New:

- **dvn and Git.** `dvn git on` writes `dvn.lock`, a small text file for Git that names the content of every data file. The data then follows `git switch`, `git diff` shows rows and columns, and `git:REV` stands for the data of a Git commit wherever dvn takes a revision. `dvn status --lock` says whether the data on the disk is that of the code, also without a repository. [How it works](https://github.com/mgao6767/dvn/blob/main/docs/git.md). Without the file nothing is different.
- `dvn tag NAME [REV]` names a commit. The name works wherever a revision does.
- `dvn show FILE` shows the columns and rows of CSV, SAS, Stata and Parquet files and of other text, from the disk or as `REV:PATH` from a commit. `--rows`, `--limit`, `--columns` and `--full` choose what to show.
- Any part of a comparison: every change has a number, and `diff` takes `--changes 101:200`, `--only added|removed|changed`, `--changed-in COLUMN`, `--columns` and `--full`. What is left out is counted, with the option that shows it.
- `--json` works with every command. For `diff` it now gives every changed row with all its values.
- **Colours in every answer.** In a terminal, green is new or in order, red is gone or wrong, yellow has changed or needs a look, and grey can wait. A suggested command that destroys something is red. `--color` works with every command, and pipes, files and `--json` get no colours. The words are the same with and without.
- Errors have a name, such as `error[pending-changes]`, and suggest commands that can be run as they are. An option after `--` is still a file name, and the error now says so.
- `diff REV` compares the working files with a commit, `log -- PATH` lists the commits that changed a file, `log --limit N` the last ones, `add FOLDER` tracks what is in it, and `checkout --output -` writes to stdout.
- `commit -- PATH` commits only some files.
- `init` keeps `.dvn` out of Git with a `.gitignore` in it.
- For programs in Rust, `dvn-core` gives every answer as data: `diff_items`, `show_items` and their relatives hand over one row at a time. A `Watch` tells how much was read and stops the work, `OpenOptions` limits how long to wait for a busy repository, and `init_apart` keeps the history outside the working folder.

Changed:

- `diff --json` has another form, `schema` 2: one object to a line, with the last one of the type `end`.
- `diff` puts the counts and notes above the rows and numbers the changes.
- `status` gives a definite answer. It reads a file whose time changed and whose size did not, instead of asking for an exact scan.
- Enums and option structs of `dvn-core` can grow. Start from `Default` and set the fields.
- Work that was done again for neighbouring chunks and rows is done once. In generated tables of up to 150 MB, comparing two versions from the history takes a fifth to a half less time, `verify` about 40% less.
- A commit finds the rows that stayed after a sample screen, and wherever blocks of rows came, went or moved. In a generated panel of 19 MB, keeping only complete cases, starting later or leaving out an industry used to store most of the table again, about 6 MB, and now adds about 0.1 MB or less. What is stored no longer grows with the number of threads. A commit that finds more old rows can take longer.
- `checkout --output` can write to a folder behind a link, such as `/tmp` on macOS. It still does not replace a file or a link.
- Every command answers, also if there was nothing to do, and no longer prints times or the number of workers.

## 0.1.0 (2026-12-24)

The first version.

- `init`, `add`, `rm`, `status`, `commit`, `log`, `diff`, `checkout`, `revert`, `verify`, `gc` and `recover` keep a linear history of data files on one machine.
- Files are cut into chunks where their content says so, each different chunk is stored once, and the rest is compressed with Zstandard. A chunk in which a few bytes changed, or in which bytes were inserted or removed, is stored as what is new. In a table of 2 million rows, 100 inserted rows added 0.03 MB.
- Tables in delimited text, SAS and Stata files are recognised, and each of their columns is packed together. A column that is added, moved or recomputed does not store the other columns again.
- `diff` shows the rows that differ in delimited text, SAS, Stata and Parquet files as a table with the marks of the Tabular Diff Format: added, removed and changed rows with their numbers, and columns that were added, removed or moved. Filtered rows, dropped blocks and new variables are counted as what they are. It fits the terminal (`--width`) and is coloured there (`--color`). SAS files may be compressed, and Parquet columns that are only stored in another way are told from those with other values. It reads only the chunks that differ. `--stat` gives one line per file without reading content, and `--regions`, `--bytes` and `--json` describe the changed bytes.
- `diff --files OLD NEW` compares any two files without a repository, and `diff REV:PATH REV:PATH` two files in the history.
- Every byte read from a repository is checked against its BLAKE3 hash. If dvn stops at any point, the repository is in the old or the new state, and an interrupted checkout is undone or completed the next time dvn runs.
- `--threads`, `--memory` and `--drive` work with every command, and one memory limit covers all buffers, queues and caches.
- The command line is parsed by `clap`: every command has `--help`, options take `--name value` or `--name=value`, and a mistake is answered with the usage and exit code 2.
- The Windows program shows its version and publisher in its file properties.
