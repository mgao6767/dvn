# Guide

The [README](../README.md) shows the everyday commands. This page explains how they behave and what the options do. Scripts and AI agents find what they can rely on in [the interface](interface.md). To keep data and code together, see [dvn and Git](git.md).

New repositories use content-defined chunking, deduplicate across paths and revisions, compress suitable chunks with Zstandard, and store sparse edits against an earlier block when that saves space. Each delta chain has at most two links, and a long run of small edits keeps reusing the same nearby base. Fixed 256 KiB blocks are also available for aligned workloads. The repository records that choice at initialisation.

## Commands

**`HEAD` names a branch, or a commit.** A new repository is on the branch `main`. A commit goes to the branch that `HEAD` names and moves it. `switch NAME` and `checkout NAME` go to another branch and put the files of its commit in place. `checkout REV` and `switch --detach REV` go to a commit on no branch: commits made there belong to none until `switch -c NAME` gives them one, and `dvn gc` removes commits that no branch and no tag leads to, once the reflog has let them go. A switch touches only the files that differ between the two commits, and stops if one of them has changes that are not committed. With `dvn.lock` the branches of Git lead: `switch`, `branch NAME` and `checkout NAME` answer `follows-git`, and `checkout REV` puts the files of a commit in place.

With `dvn git on`, `dvn log` starts at the data commit of the current checkout. A [separate data remote](git.md#sharing-the-data-of-a-git-commit) lets a co-author see the same history. Push with `dvn push` and fetch with `dvn fetch`. Use Git to merge branches, then check the result with `dvn status --exit-code git:HEAD`.

**A checkout of paths leaves `HEAD` alone.** In a standalone repository, `checkout -- PATH` copies the staged version to disk. If nothing is staged, that is the version in `HEAD`. Even `-f` leaves the index intact. `checkout REV -- PATH...` changes only those files, and a folder stands for the files in it. `checkout REV -- .` in the top folder restores the tracked set of that commit. It also stages them, so the next `commit` records them as the next version. `restore --source REV PATH...` changes only the working files and asks nothing: it replaces changes that are not committed.

**A revision** is `HEAD`, a branch, a tag, the start of a commit ID with 8 digits or more, or `data:` with the ID of the files. `HEAD@{N}` is the commit that `HEAD` was at N moves ago, as `dvn reflog` lists them, `BRANCH@{N}` the same for a branch of this repository, and `stash@{N}` an entry of the stash. `~N` after it goes N commits back and `^` one, as in `main~2`, and `^2` goes to the second parent of a merge. These steps also work after a short commit ID, as in `a81e7c50^2`. A tag comes before a branch of the same name.

Use `refs/tags/stash` or `refs/tags/ORIG_HEAD` to select a tag that shares a name with a special revision. If an older tag is named `begin..end`, that exact spelling selects the tag. Use `refs/heads/begin..refs/heads/end` to select the range between the two branches.

**Read the graph.** `dvn log --graph` draws the branches beside the commit details. Use `dvn log --graph --oneline` for the short IDs, names and subjects. Each `*` marks a commit. Read down from a merge to follow the lines to its parents. Where the lines meet again, the two branches share an earlier commit.

The graph keeps each branch together, so an older commit on one side may appear above a newer one on the other. A child always comes before its parents. `-n 5` counts five commits, however many lines the drawing takes. A range limits the graph to the commits in the range. With a path or `--key`, lines can pass over commits that did not change the selected data.

```sh
dvn log --graph --oneline -n 10
dvn log --graph main..corrections
dvn log --graph --key loan=1004 --columns rate -- loans.csv
```

**Compare two branches.** An omitted end stands for `HEAD`. For instance, `dvn diff ...origin/corrections` shows what changed on the incoming branch since the last common commit.

| Command | What it shows |
|---|---|
| `dvn log A..B` | Commits on B that A lacks |
| `dvn log A...B` | Commits unique to either side |
| `dvn diff A..B` | Differences between the two tips, as with `dvn diff A B` |
| `dvn diff A...B` | Changes from the merge base of A and B to B |

Two branches can have more than one merge base if each merged the other independently. In that case `diff A...B` warns and gives the ID of the base it chose. With no common commit it stops. You can still compare the two tips.

**Branch names and revisions.** `dvn switch topic` creates a local branch following `origin/topic` when only one remote has that branch. `dvn branch local origin/topic` sets the same upstream explicitly. `branch -d local` checks whether that upstream contains the tip of `local`, falling back to `HEAD` when the upstream cannot be resolved. `topic` and `topic/sub` cannot both be branch names.

`@{u}` names the current upstream. `@{-1}` names the previous checkout and `dvn checkout -` returns to it. Quote names with braces in PowerShell. After a reset, merge or rebase that moves the branch, `ORIG_HEAD` names the earlier tip. Use a branch or tag to keep it.

**`revert COMMIT`** makes a new commit after `HEAD` in which each file that the commit changed is what it was before the commit. A file that has changed again since then stops it with `conflict`. `revert HEAD` on a clean tree gives the parent's tree. In a standalone repository, the parent of the first commit is the empty tree.

- **The index holds what the next commit takes.** `add PATH...` stores what the files hold now and stages it, for a file and for every file below a folder, and stages as removed a tracked file below it that is gone. `add -u` takes only tracked files. `add -A` also adds new files. Without a path each looks through the whole repository. Use `dvn add -A -- data` to limit it to one folder or `dvn add -- '*.csv'` for CSV files. Quote the pattern so dvn sees it. The same `*` and `?` patterns work in `log` and `diff`. The path `.` selects the current folder. A file changed after `add` is committed as it was staged, until it is added again. A file `.dvnignore`, with the syntax of `.gitignore`, names files that `add` of a folder and the untracked list of `status` leave out. Use `dvn add -f -- data/results.tmp` to include one ignored file. With `dvn add -f -- data`, ignored files anywhere under `data` are included too.
- **`merge NAME`** brings the commits of a branch, a tag or a commit into the branch of `HEAD`. If the branch has nothing that the other lacks, it moves forward to it and no commit is made: `--no-ff` makes one all the same, and `--ff-only` refuses everything else. Otherwise dvn finds the commit that both lines come from and compares, for each path, the ID of the file there, here and on the other side. No content is read. A file that only one side changed, added or removed is taken from that side, and a commit with two parents is made, with the message `Merge branch 'NAME'` or the one after `-m`. If one side moves a file without changing its bytes and the other edits it, the edit follows the move. The old and new names must match one to one by file ID.
- **A file that both sides changed is unmerged**, and so is one that one side changed and the other removed. dvn writes nothing into such a file. It stays as this branch has it, the merge stops with exit code 1, and the repository keeps the three sides. `status` lists the unmerged files, `diff --theirs`, `--ours` and `--base` compare the working file with a side, and `restore --theirs PATH` or `--ours` makes it what a side has. `add PATH` then settles the file as it is now, and `rm PATH` as removed. Only the name of the file itself settles it, never its folder, `-A` or `-u`, and `commit -a` stops while a file is unmerged. `merge --continue`, or `commit -m`, makes the commit. `merge --abort` puts the files that the merge changed back as the last commit has them and leaves the others alone.
- A merge starts from the last commit: it stops if files are staged, or if a working file that it would replace has changes or is not tracked. While it is open, `switch`, `revert`, `reset --soft` and a commit of named files wait, and `reset --hard` ends it. If several commits are equally good bases, dvn merges them recursively to get a common snapshot. If that would require resolving a conflict, dvn treats a file as unchanged only when all the bases agree with that side.
- **`commit --amend`** makes a commit with the parents of the last one in its place, with what is staged, the message after `-m` or else the one it had, the author it had and a new time. It is refused during a merge and before the first commit.
- **`cherry-pick COMMIT...`** applies commits in the order they are given, and `A..B` from the oldest on. Each is applied by file against the commit before it: a file that the commit changed and that is here as it was before the commit becomes what the commit made of it, and a file that is here already what the commit made of it stays. The new commit has one parent, the message and the author of the old one, and a new time. A pick that would change nothing stops. Run `dvn cherry-pick --skip` to pass over it or `dvn cherry-pick --abort` to go back. It starts from the last commit: staged files stop it with `pending-changes`, and so does a working file that it would replace and that has changes.
- **`rebase [--onto NEWBASE] [UPSTREAM [BRANCH]]`** applies in the same way the commits that lead to `HEAD` and not to UPSTREAM, without the merges among them, after NEWBASE or else after UPSTREAM. It skips a change already applied upstream when the paths and the before and after file IDs match exactly. It needs every tracked file as the last commit has it. While it runs `HEAD` is on no branch. The last step moves the branch to the new commits and `HEAD` back onto it. If the branch has nothing that UPSTREAM lacks it only moves forward, and if UPSTREAM is where the branch starts nothing happens.
- **`rebase -i`** writes those commits as a list, the oldest first, and opens it in the editor that Git would take for it: `GIT_SEQUENCE_EDITOR`, `GIT_EDITOR`, `VISUAL` or `EDITOR`, and else `vi`, or Notepad on Windows. What the list says when the editor ends is what happens. `pick` applies the commit. `squash` makes it one commit with the commit before it, under both messages, and `fixup` under the message of the one before. `edit` and `reword` apply it and wait: `commit --amend` then replaces it, with another message or with what is staged, and `rebase --continue` goes on. `drop`, or no line, leaves the commit out. Lines in another order are applied in that order. A list that names an unknown commit or command, or one commit twice, or no commit at all, changes nothing. dvn has no editor for messages, so `reword` waits as `edit` does. A commit that is what the rebase would make anyway, with the same parent, files and message, is kept as it is.
- **A commit of a sequence that changed a file which was changed here as well stops the sequence**, with exit code 1 and the file unmerged as in a merge. `add PATH` settles it. `--continue` then makes the commit and applies the rest. If the resolution leaves no change, a rebase moves on and a cherry-pick waits for `--skip`. `commit -m` makes it by hand, with one parent. `--skip` puts the files of that commit back to what the last commit has and applies the rest. `--abort` puts the files, the index and `HEAD` back to where the sequence began. A cherry-pick keeps the commits it made until then only if it ends.
- **`stash`** stores three commits as Git does, for the working files, the index and with `-u` the untracked files, and names the first in the state. `apply` and `pop` take each file that the entry changed and that is now as it was when the entry was made. A file that changed on both sides stops them before anything is written, and so does a working file with changes that the entry would replace. Files that the entry added are staged, and with `--index` everything that was staged is staged again. `stash push PATH...` takes only the named files and folders: the entry has every other file as the last commit has it, and the working files and the index stay as they are for those. `stash -p` asks for each file that differs, and takes those that are answered with `y`, or with `a` for it and all that follow. It asks by file and not by hunk, because a file is the smallest piece that dvn merges.
- **The reflog** has one entry for every state in which `HEAD` names another branch or commit, and each local branch has its own reflog. As in Git, `dvn branch -m side paper` moves the reflog to `paper` and records the rename. The previous `side@{0}` is now `paper@{1}`. Deleting a branch removes its reflog. `gc`, `fsck` and `forget` follow the commits that the reflogs still name. `gc` first removes the entries that are too old. The names of branches alone decide what `fetch`, `push` and `clone` send.
- **A remote is another repository**, named by its path or by `file://` and the path, or on another machine as `ssh://[USER@]HOST[:PORT]/PATH` or `[USER@]HOST:PATH`. For another machine, `ssh` starts `dvn upload-pack PATH` there for a fetch and `dvn receive-pack PATH` for a push, for the length of that one command, as [protocol.md](protocol.md) describes; `DVN_SSH_COMMAND` gives the `ssh` command with its options, such as `ssh -i KEYFILE`, as `GIT_SSH_COMMAND` does for Git, and `DVN_SSH` names another program alone, and `DVN_REMOTE_DVN` names the `dvn` there if it is not on the path. `branch -u REMOTE/BRANCH [NAME]` says which branch of a remote a branch follows, and `--unset-upstream` ends that. `clone PATH [DIR]` makes a repository like its source, with the same profile and storage, knows the source as `origin`, and lets its branch follow the one there. `fetch` copies the commits that are missing and moves `REMOTE/BRANCH`, and nothing else. `pull` fetches and moves your branch forward when possible. If both sides have new commits it stops after fetching. Review `dvn log --graph --oneline HEAD...@{u}` and choose `dvn merge origin/main` or `dvn pull --rebase`. A branch missing from this fetch cannot be pulled. `push` copies what the other repository lacks and moves its branch if the new commit comes after the old one, or with `--force`. Without names, `fetch`, `pull` and `push` mean the branch that this one follows: `clone` sets that, and so does `push -u REMOTE BRANCH`.
- **A remote can be read over HTTPS**, as `https://HOST/PATH`, wherever a web server gives out the files of a repository, bare or with working files. `clone`, `fetch` and `pull` ask for the records and the parts of packs that are missing, as [protocol.md](protocol.md#over-https-the-files-themselves) describes, and check each against its ID; `push` answers `read-only`. dvn follows redirects, and uses the proxy of the environment and the certificates of the system. The tags come from the file `info/tags`, which dvn keeps and `update-server-info` writes anew.
- **A push goes over HTTPS** where the web server starts `dvn http-backend` for a request, which is a CGI program like `git http-backend`: it answers one request and ends. The web server gives it `DVN_PROJECT_ROOT`, the folder below which the repositories are, and no request reaches anything outside it. Everybody who reaches it may fetch. A push needs a login that the web server has checked, which it says in `REMOTE_USER`, or `DVN_HTTP_RECEIVE=1` for a server that checks in another way. A client asks a web address first whether a dvn answers there, and reads the files if none does. A push is several requests, none longer than about 64 MiB of chunks, and the receiver rechecks the branch under the writer lock before publishing it. If another writer moved or removed the branch, the push stops with `remote-changed`. Forced tag updates also check the previous tag values. Upgrade both HTTP peers before replacing tags with `--force --tags`. [protocol.md](protocol.md#over-https-a-program-that-the-web-server-starts) has the requests.
- **A login for a web server comes from Git.** When a server answers 401, dvn runs `git credential fill`, sends the login as Basic authentication, and tells Git with `approve` or `reject` whether the server took it. dvn stores no password and prints none. The login goes over `https`, and over `http` only to `localhost`, `127.0.0.1` and `[::1]`. `login-required` says that Git is not there or has no login for the host, and `login-refused` that the server did not take it.
- **A bare repository**, from `init --bare DIR` or `clone --bare`, has no working files and no index. It is what several people push to. `push` does not move the branch that a repository with working files is on, since its files would no longer be those of its commit.
- A shared repository belongs on a real disk or a network drive, where a file lock holds for everybody: a push takes the writer lock of the other repository, waits up to 30 seconds for it and then stops with `repository-busy`. A folder that a sync service copies has no such lock and gets conflicting copies.
- Two repositories exchange commits only if they have the same `--profile` and `--storage`, otherwise `other-format`. Content that `forget` took out in the receiving repository does not come back by a fetch or a push, unless the last commit of the pushed branch holds it again.
- `config user.name` and `config user.email` set who makes the commits of this repository. `DVN_AUTHOR` comes before them and the configuration of Git after them. `remote -v` and `config --list` show what is set.
- `rm PATH` deletes the working file and stages the removal, and `-r` takes the tracked files of a folder. It stops if the file holds content that no commit has, unless `-f` is given. `rm --cached` stages the removal and preserves working bytes.
- `restore PATH` makes the working file what the index has, which is the last commit if nothing is staged. `restore --staged PATH` makes the index what `HEAD` has and leaves the working file. `reset` does that for every file, and `reset REV -- PATH` for some. `reset --soft REV` moves the branch alone, `reset --mixed REV`, the default, the branch and the index, and `reset --hard REV` the working files too, which loses changes that are not committed.
- With `dvn.lock`, Git has the index of the project. `add` then only registers files, `commit` reads the bytes of every tracked file then present on disk, and what stages or unstages answers `follows-git`.
- `status` names the branch, then what is staged, what changed and is not staged, and what is not tracked. `status -s` prints the short form of Git. Both take a file with the same size, time and identity as unchanged. Use `status --exact` if a script can preserve the time of a file it rewrites.
- `commit` takes the staged bytes without reading the working files again. If nothing is staged, it checks for unstaged edits before reporting that nothing changed. `stash -p` and `rebase` also check for edits even when file sizes and times match.
- `show REV` shows a commit as `log` does, and then what it changed as `diff` does, against the commit before it. A file of that name on the disk comes first.
- `show FILE` shows the columns and the first 20 rows of a CSV, SAS, Stata, SPSS, R, Parquet, Feather or Excel file, other text or a [scientific array](#scientific-arrays), from the disk or, as `show HEAD~3:loans.dta`, from a commit. `--rows 501:520`, `--limit`, `--columns` and `--full` choose what to show.
- In a CSV file, a note in double quotes can take several lines. If it starts on line 2 and ends on line 4, `dvn show loans.csv --rows 2` gives the entire record. The next record starts on line 5. `--limit 2` shows two records however many lines they take. The same applies to tabs, semicolons and vertical bars between fields.
- `commit -m MESSAGE` records what is staged. With nothing staged and a changed file it ends with `nothing-staged`. `commit -a` records every tracked file as it is now and leaves out those that are gone. A file with a new name needs `add` first. `commit -m MESSAGE -- PATH` commits only these files as they are now and does not read the others, which keep their changes for a later commit.
- `commit` names the branch. On no branch it warns and `switch -c NAME` keeps the work. If `commit -a` finds no changes, it warns of any untracked files.
- After a script writes a file, run `dvn add FILE` and `dvn commit -m "Update"` every time. Each `add` reads the file and stages its current bytes. The commit takes that copy even if the file changes again. If nothing changed, there is no new version.
- `log -- PATH` lists only the commits that changed a file.
- `log --key loan=2 --columns rate -- loans.csv` follows one row. Leave out `--columns` for all its values. See [the history of one observation](#the-history-of-one-observation).
- `diff` shows the rows that differ as a table, for delimited text, SAS, Stata, SPSS, R, Parquet, Feather and Excel files. For [scientific arrays](#scientific-arrays) it compares values at the same positions. [How to read it](#reading-a-diff). Without revisions it compares the working files with the index, which is the last commit if nothing is staged. `diff --staged` compares the index with the last commit, `diff REV` compares the working files with a commit, as `diff HEAD` with the last one, and `diff A B` or `diff A..B` compares two commits. [Any two files](#comparing-any-two-files) can be compared as well. An old row and a new row at the same place count as one changed row if their first fields are equal or if at least half of their fields are. The first line of each file counts the rows and names the columns that were added or removed. The first line gives the column names if none of its fields is a number and the row below it has one, or if an option asks for a column that is among them. Otherwise columns go by number. Rows of which only the line break changed are counted and not listed. Lines without columns, such as JSON lines, are shown whole.
- If the columns of a table have other names or another order than before, rows are compared by the names both versions share. A renamed column counts as one removed and one added, unless [`--rename`](#rows-in-another-order-new-names-and-rounding) says what it is: `diff` does not guess. SAS and Stata files are compared in the same way, with dates and numbers written out. If a SAS file marks rows as deleted and `diff` cannot tell them from the others, it says so. Compressed SAS files (`COMPRESS=CHAR` or `BINARY`) are unpacked while they are compared, also against a version that is not compressed or compressed in the other way.
- Stata keeps long strings (`strL`) apart from the rows. A change to one string can affect several rows. `diff` counts each of them. Moving the same text from an ordinary string to a long one leaves the table ID unchanged. In 0.6.1 and earlier, dvn skips all long strings.
- If the long strings include binary data or exceed the limits below, `diff` names the columns it skips. In that case `0 changed` covers only the values compared. Use `diff --exit-code` to check for any change to the file, including the skipped values.
- For Parquet, `diff` unpacks the columns whose stored bytes differ and compares their values. Columns that are only stored in another way, for example after a change of the compression level, are named as such. Since 0.7.1, dvn also reads Brotli pages. A structure has a column for each member, and a map has separate columns for keys and values. For unsupported nesting, `diff` says whether the stored bytes differ. If a page exceeds the 16 MiB limit, `diff` names the columns whose stored bytes differ and explains why it could not compare the rows.
- For R, `diff` and `show` read data frames, tibbles and data tables that `saveRDS` wrote, packed with gzip as by default or not packed. Values are compared, not types: a factor that became text or an integer that became a double is named, and its rows count as equal. So are other levels, labels and other attributes, and numbers that R keeps as names of the rows. Row names that are text are a column of their own, `row.names`. Times are shown in UTC. Columns that hold lists, matrices, complex numbers or raw bytes are not compared, and `diff` says whether their stored bytes differ. Files of `save` (`.RData`) and those packed with `xz`, `bzip2` or `zstd` are only stored. To compare packed files that hold more than 8 MiB, `diff` takes about 0.3 MiB per column on top of `--memory`, and it reads at most 4,096 columns. Files that are not packed have neither limit. Nothing unpacked is written to the disk.
- For Feather, `diff` and `show` read files of version 2, which are Arrow files, as `write_feather` of R and `to_feather` of pandas write them, packed with LZ4 or Zstandard or not at all. Values are compared, not types: an integer that became a double is named, and its rows count as equal. Categories are compared by their values, times of any unit by the moment they mean. A list or structure appears in one cell. A map appears as a list of pairs, keeping the order and any repeated keys. dvn names the columns it cannot compare. A file is in batches of rows, and one batch at a time is unpacked into memory, so a file that was written as one batch of many gigabytes needs a higher `--memory`. Feather files of version 1 are not read.
- For SPSS, `diff` and `show` read system files, `.sav` and `.zsav`, however their rows are packed. Numbers are shown as they are stored, and so are those that have labels: a row says `1`, not the label that SPSS shows for it. Dates and times are written out. A missing number is `.`, and the ranges that a variable declares as missing are not applied. Texts are compared without the blanks at their end. If only labels, formats or other parts of the dictionary differ, `diff` says so and the rows count as equal. A row of such a file is found by reading the rows before it, so `diff --key` on a file of many gigabytes takes longer than on a Stata file.
- For Excel, `diff` and `show` read one sheet of an `.xlsx`, `.xlsm`, `.xlsb` or `.xls` workbook: the one that `--sheet NAME` names, or the first one that is not hidden. Its table reaches from the first to the last row and column that hold a value, and its first row gives the names if it holds only texts above a row with a number, as in a CSV file. Values are taken as they are stored and not as they are formatted: a number with all its digits, a date as `2024-02-29`, and of a formula its last result. A text that reads like a number, a date or `TRUE` starts with an apostrophe, as Excel marks it, so `5` and `'5` are told apart. A line break in a cell is written `\n`. `diff` also names the other sheets that differ, came or went. Formulas, formats and charts are not compared. A workbook is read into memory, so one that needs more than a quarter of `--memory`, or more than 1 GiB, is not read. For an `.xls` file, which is read as a whole, that is a file above a sixteenth of this. Binary workbooks (`.xlsb`) and those with a password are only stored.
- What lies between two listed rows was compared and is the same in every column that both versions have. The list is not always the shortest one: a block of rows that moved a long way shows as removed and added. Every change has a number, and [any part of a long list](interface.md#a-part-or-all-of-it) can be asked for. `--limit N` caps the changes listed per file, 100 unless you say otherwise, and the counts stay exact.
- In text files each row has the number of its line, counting from 1. A quoted value with a line break makes a row take several lines. In SAS, Stata, SPSS, R, Parquet and Feather files the first row of data is row 1, and so it is in a sheet of a workbook, below the names. A removed row has the number it had in the old version. Numbering means counting the line breaks before a row, so `diff` does it by itself only if that reads at most 1 GiB of the file, and gives the byte where the row starts otherwise. In a compressed SAS file the rows on the pages before a row have to be counted, with the same limit. `--numbers` counts in any case.
- A file with a zero byte or a line longer than 4 MiB where it is compared is not taken for lines. `diff` then gives its sizes and how many bytes its changed chunks hold.
- Where a change can be inside a quoted field, `diff` reads both tables to find the records. Each record can take up to 4 MiB. If a quotation never closes or the records have different numbers of fields, ordinary `diff` can still compare lines. With `--key`, dvn explains why it cannot pair the records.
- `diff --stat` prints one line per file from repository metadata and reads no content. `--regions` describes chunk alignment. `--bytes` narrows each unmatched region to a list of byte edits. Copying the unchanged bytes and substituting the listed ranges turns the old file into the new one. It also counts `positional_bytes_changed`, which compares equal offsets and so counts nearly everything after an insertion. Neither list is a minimal edit script. `--limit N` caps each list per file, and the counts stay exact.
- `checkout REV --output DEST -- PATH` writes one file as it was to a new place, and `--output -` to stdout. `checkout REV --into FOLDER` writes every file of that version below a folder, each at its path, or only the PATHs that follow `--`. It replaces no file: if one of the places is taken, nothing is written. `checkout --force REV -- PATH` can recover a missing tracked file in place or discard pending bytes. Export refuses an existing destination. Checkout and export both protect untracked files.
- `gc --dry-run` reports reclaimable apparent file lengths. `gc` verifies reachable history before collecting obsolete state, abandoned objects and recognised temporary files. GC also combines adjacent small packs, leaves packs of 256 MiB or more alone while everything in them is in use, verifies their complete history, and publishes the new catalogue before collecting superseded packs.
- The history is the folder `.dvn`. A copy of it is a backup, also one from a program that leaves out empty folders: dvn makes those again. In a Git repository, [Git leaves `.dvn` alone](git.md#what-dvn-git-on-sets-up).
- `dvn --help` lists commands and revision syntax. `--json` works with every command. [Its lines, the exit codes and the names of errors](interface.md)

To rescue an abandoned commit, give it a branch or tag before running `gc`. A loose commit may survive an interruption after its data has left the active packs. When you use an ID or `ORIG_HEAD` to give it a name, dvn checks the history that the new name would bring back, including its parents.

If `gc` reports that it published a catalogue but stopped cleanup, keep the repository intact, including the older packs and states. Run `dvn fsck` and repair any damaged data from a good copy before retrying collection. Opening the repository after an interrupted sweep discards the old deletion plan.

If `fsck` reports an unreadable commit after a reset, the reflog may be its last link to the repository. Keep the repository intact while recovering it from a good copy. `gc` stops if a tag is damaged or a commit kept by the reflog is present but unreadable.

For long histories, `clone` and `fetch` add the commits they receive to a local index. `gc` fills in missing entries as it checks the history. A file log can then skip snapshots where the file could not have changed. The same commands work without the index, and `gc --dry-run` leaves it alone.

## The history of one observation

Which commit changed a patient's blood pressure? If each patient has one row, use the patient number. If there are several visits, name the visit too. Give one exact filename after `--`. It can be a file that has since been deleted. Use ordinary `dvn log` for a directory or pattern.

```sh
dvn log --key patient=206 --columns sbp -- readings.dta
dvn log --key patient=206,visit=3 --columns sbp,dbp -- visits.csv
```

The log includes the first appearance of the row and its removal. Sorting the table or editing another patient's record makes no entry. Use `--oneline` for a list of commits, `-n 3` for the latest three matches, or a range such as `submitted..HEAD`. The count is of matching commits.

At a merge, `dvn log -- readings.dta` follows the parent that supplied the file. With `--key`, the same rule applies to the selected values. If the parents disagree and the merge keeps one parent's value, the change appears under the commit that made it. A value different from every parent's gets an entry at the merge.

To see an edit that the merge discarded, start from that side. Immediately after the merge, `dvn log HEAD^2 -- readings.dta` shows the incoming branch's version history. Run `dvn log --graph --oneline` without a file to see both branches.

Give one path after `--`. Use a column name or its number from 1. Names keep working when columns move. In a workbook use `--sheet NAME` to keep following the same sheet. Keys match the written value, so `007` and `7` differ. Quotes around a CSV field do not count. If the key matches twice in a version that dvn reads, dvn stops with `duplicate-key`. If a column you named is absent or a version cannot be read, narrow the range to versions with that layout and content. The command reads the history on this machine, including commits brought by `dvn fetch`. A copy of `dvn.lock` alone does not contain those commits.

## Advanced branch check

A script can check for a branch before it commits. On `main`, `dvn symbolic-ref HEAD` prints `refs/heads/main`, or just `main` with `--short`. On no branch it fails, so `&&` skips both commands.

```sh
dvn symbolic-ref --short HEAD && dvn add FILE && dvn commit -m "Update"
```

## Comparing any two files

```console
$ dvn diff --no-index old.csv new.csv               # two files on the disk, no repository needed
$ dvn diff HEAD~3:prices.csv HEAD:prices_v2.csv  # two files in the history
```

- The output is the same as for two versions of one file, with both names in the first line, and all options work as usual.
- `--no-index` reads both files whole, also with `--stat`, because nothing is recorded about them. It writes nothing, and it stops with an error if a file changes while it is read.
- In `REV:PATH` the path is relative to the current folder, as everywhere in dvn.
- The order of rows matters, because a dataset in another order is another file. Rows are paired in the order of the files. Added columns, filtered rows and dropped years do not disturb that: rows without an equal partner are paired by the columns that stayed the same. Two files that are sorted differently show most rows as removed and added, unless [`--key`](#rows-in-another-order-new-names-and-rounding) says which rows belong together.
- Delimited text is compared with delimited text, Parquet with Parquet, R files with R files, workbooks with workbooks, and SAS and Stata files also with each other, by the names of their columns. For other pairs, such as CSV and Parquet, `diff` says that the formats differ. If two text files separate their columns with different characters, whole lines are compared.

## Scientific arrays

Start with `dvn show FILE`. For one image it gives the dimensions and a preview. For a file with several images or variables it lists their names and dimensions, then shows the first 20 readings across the file. The same commands work on disk and in a commit.

```console
$ dvn show spectrum.npy --rows 101:110
$ dvn show measurements.npz --limit 10
$ dvn diff --no-index raw.fits corrected.fits --tolerance 0.001
$ dvn show volume.nii.gz --rows 257:260 --columns 1,2,3
$ dvn diff HEAD~1 HEAD -- density.mrc
```

A vector has one value per row. In a grid, consecutive values along the fastest axis make up one row. For example, a NIfTI volume of `128 x 256 x 10` has 128 columns and 2,560 rows. The first slice occupies rows 1 through 256. Row 257 starts the second slice. All numbers start at 1.

By default `diff` compares the same positions. A peak moving from sample 10 to sample 11 changes both readings. For a single grid the format, element type, shape and axis order must agree. A compressed NIfTI file can be compared directly with an uncompressed one.

**Stored numbers and measurements.** An image can store small integers and give a scale and offset in the header. With a scale of 0.5 and an offset of 10, a stored 12 means 16. For [FITS](https://docs.astropy.org/en/latest/io/fits/usage/image.html) and [NIfTI](https://nipy.org/nibabel/nifti_images.html), `show` gives 16 and `diff --tolerance` works in those same units. Check spacing, orientation and units when an image header differs. dvn does not align or resample images.

### Several arrays in a file

An HDF5 file is like a directory. A path such as `/run/counts` names one dataset in it. A NetCDF file holds named variables, such as temperature and time. A FITS file can store a measured image, its uncertainty and a mask in separate header and data units (HDUs).

```console
$ dvn show run.h5 --limit 10
$ dvn diff --no-index monday.nc tuesday.nc
$ dvn diff HEAD~1 HEAD -- sky.fits
```

For HDF5, NetCDF, MATLAB, NumPy archives and FITS with several arrays, each row gives the name, the index within that array and the value. For example, a change in the second row and second column of a count matrix can look like this.

```text
  #  row  @@   dataset      index  value
  1    6  ->   /run/counts  2,2    17->19
```

`row` counts from the start of the file's preview table. `index` gives one-based coordinates in the array's own axis order. Use `--rows` to page through the file. By default `diff` matches arrays by name and index, so adding a dataset does not shift the comparison of the others. A change in shape removes the old grid and adds the new one.

An archive written with `numpy.savez` or `numpy.savez_compressed` holds several named arrays. A structured array can also have fields. For example, `orders.product` names the product field of `orders`. A FITS file can have both images and tables. In that case, `SCI` might be a telescope image and `CAT.flux` a column of measurements in the star catalogue. A list of readings of varying length gets one name per row, such as `RUN.values[2]`.

For complex numbers, `show` gives the real and imaginary parts separately. For color images, it gives the red, green, blue and optional alpha channels. `diff --tolerance` applies to each component.

| File | What dvn reads |
|---|---|
| NumPy `.npy`, `.npz` | Versions 1 through 3, C or Fortran order. Booleans, 8–64 bit integers, 16–64 bit floats, complex numbers, text, dates, durations, structured fields and object arrays of ordinary Python values. |
| FITS `.fits`, `.fits.gz` | Primary images, random groups, image extensions, ASCII and binary tables and tile-compressed images. Integer `BLANK` and `TNULL` codes are missing. Fixed-width ASCII text retains its padding. |
| NIfTI `.nii`, `.nii.gz` | Single-file NIfTI-1 and NIfTI-2 volumes with binary, integer, real, complex, RGB or RGBA samples. The gzip checksum is checked before showing any rows. |
| MRC and CCP4 `.mrc`, `.map` | Plain and gzip-compressed maps with a machine stamp and axis order. Modes 0, 1, 2, 3, 4, 6, 12 and 101 include complex numbers, half precision and packed 4-bit values. |
| HDF5 `.h5`, `.hdf5` | Grouped arrays, text, enumerations, compound records, lists and local object references. Includes chunked and shuffled data with gzip, LZF, LZ4 or Zstandard compression. External files and plugins are never opened. |
| NetCDF `.nc`, `.nc4` | Variables in classic, 64-bit offset, CDF-5 and HDF5-based NetCDF-4 files. The last axis of a character array gives each string's width. |
| MATLAB `.mat` | [MAT-file versions](https://www.mathworks.com/help/matlab/import_export/mat-file-versions.html) 4, 6, 7 and 7.3, including compressed files. |

For NetCDF, dvn checks explicit `_FillValue` and `missing_value` codes before applying `scale_factor` and `add_offset`. For example, if `-999` means missing, `show` gives a null even if the scale is 0.5. Generic HDF5 datasets show stored values. dvn does not convert units. A table ID ignores row order and metadata. Use the file ID to check the whole file.

NumPy uses [pickle for object arrays](https://numpy.org/doc/stable/reference/generated/numpy.lib.format.html). For example, `np.array(["west", None, "east"], dtype=object)` gives three rows with a missing value in the middle. dvn reads a limited set of values directly, including numbers, booleans, strings, bytes, lists, tuples and dictionaries. It never calls Python or loads a class from a file. If a member of a NumPy archive needs a custom class, dvn names the skipped member and shows the other arrays.

When a grid would need more than 65,536 columns, dvn shows one value per row with its coordinates. Image headers can take up to 8 MiB. Large numeric arrays in MATLAB, HDF5 and NetCDF-4 files can be read in sections. For example, `dvn show run.h5 --rows 1000001:1000010` requests ten readings. A compressed MATLAB 7 variable still needs a pass to check its checksum.

For data that must be held in memory, the reader allows an eighth of its budget for the input and another eighth for decoded values. This leaves room for both sides of a comparison and temporary copies. Examples include NumPy archives, structured arrays, classic NetCDF, FITS tables, decoded tiles and gzip-wrapped FITS files. If some datasets are skipped, dvn says so and withholds the table ID. Storage and checkout still preserve every byte.

### MATLAB workspaces

A MATLAB script can save several variables together. Try this at the MATLAB prompt in a dvn repository.

```matlab
price = [12 17 21; 14 19 23];
store = {'North'; 'South'};
save('sales.mat', 'price', 'store')
!dvn add sales.mat
!dvn commit -m "Save prices for both stores"
price(2,3) = 25;
save('sales.mat', 'price', 'store')
!dvn diff -- sales.mat
```

Look for `price` at `2,3`. The third price for the second store changed from 23 to 25. `dvn show sales.mat` lists variables and their sizes. The first index varies fastest, as it does in MATLAB.

A cell has a name such as `store{2,1}`. Structure fields and table variables use a dot, as in `sales.price`. Each row of a character matrix is one string. For a complex array `z`, `z.real` and `z.imag` give the two components separately. Dates give milliseconds since the Unix epoch, with fractional corrections and time zones when present.

Sparse matrices store only selected entries. dvn fills in zeros as it reads the requested rows. For example, `dvn show model.mat --rows 1000001:1000010` can inspect part of a large sparse matrix without expanding it in memory. A full comparison still visits every position.

For a saved function, dvn can show its description and the values it captured, without running it. For a class it does not recognize, dvn looks for stored properties. For example, `sample.class` can give the class name and `sample.data` its measurements. Methods and computed properties are never evaluated. If the stored data cannot be read, dvn reports an incomplete preview and withholds the table ID.

## Data that must be destroyed

A history keeps every version, and `dvn rm --cached` only stops tracking a file. When a licence ends or a person asks to be removed, the old versions have to go as well:

```sh
dvn commit -m "Remove withdrawn participants" -- data/survey.csv
dvn forget -- data/survey.csv
```

Review the preview, including other paths with identical contents and versions that will stay. Only after checking it, use `dvn forget --force -- data/survey.csv` to apply it. The operation cannot be undone. To stop tracking a file first, run `dvn rm --cached -- data/survey.csv` and `dvn commit -m "Stop tracking the survey"`. Check other branches and the lock before expecting every copy to be gone. A folder stands for all files that were ever in it.

- Commits keep their IDs, and they keep the name, the ID and the size of what was forgotten. `dvn log` is unchanged. Asking for the content gives the error `forgotten`, and `dvn fsck` counts such versions apart.
- What goes is the content that only these versions had. Rows that a later version still holds are part of that version and stay. Newer versions that were stored as differences from a forgotten one are stored again on their own.
- If another file held exactly the same content in some commit, it is forgotten there too. The current commit, local branch tips, staged files and the current `dvn.lock` keep their copies. Check the preview for other paths, stash entries and Git branches or tags that would lose a version.
- A stash alone cannot keep a version. In the preview, `stash@{0}` is the latest stash, `stash@{0}^2` is its index and `stash@{0}^3` holds any untracked files it took. If the index loses a file, `dvn stash apply` can still bring back the working files when those are intact.
- Adding or committing the same bytes again makes them available to every commit that names them. Only do this if you mean to keep those data again.
- The working files are never touched. If `forget` is stopped, the versions count as forgotten from then on, and `dvn gc` or the same command removes what is left.
- dvn deletes its own files. It cannot wipe the drive, and it does not reach backups, copies or `dvn.lock` files in Git, which keep the ID and the size but no content.
- A version of dvn before this one takes a forgotten version for damage.

## Rows in another order, new names and rounding

```console
$ dvn diff --key loan,year                pair rows by their values in these columns
$ dvn diff --rename rate int_rate         a column that has another name now
$ dvn diff --tolerance 0.001              numbers this close to each other are equal
```

These options of `diff` work together, with every table that it can compare, and with `--no-index`.

- **`--key COLUMNS`** pairs the rows whose values in these columns are the same, wherever they stand. Together the columns must tell all rows of a version apart. If they do not, no rows are compared, and `diff` names two rows that have the same key and counts the others. Changed and added rows are listed in the order of the new version, and the removed ones after them. A note says if the rows that both versions have are in another order. In text files, keys are compared as they are written, so `7` and `007` are two keys unless `--key-numbers` is given. `diff` reads both versions whole. It hashes each key and the shared values once per row. If the fingerprints or row positions exceed the memory allowance, dvn sorts them in temporary files. These files contain fingerprints and positions only and are removed when closed.
- **`--rename OLD NEW`** compares a column of the old version with one of another name in the new version. Repeat it for more columns. The names are given on their own, so they need no quotes for a comma. The table heads the column with `old->new`, and other options take either name. If exactly one column went and one came, `diff` prints the option that would pair them, but does not use it.
- **`--key-numbers`** takes two values of the key for the same if they are the same number, however it is written: `7`, `007`, `7.0` and `70e-1`. Every digit counts, so two long identifiers that differ only in their last digit stay apart. A value that is no number is compared as it is written. The key column then counts as changed in the rows where the writing differs. Use it for identifiers that one program wrote with leading zeros and another without.
- **`--tolerance NUMBER`** takes two numbers for equal if they differ by no more than this. A row without another difference is then not listed and not counted as changed. Notes say how many values were equal only in this way, by column, and give the largest difference in each column, including those above the tolerance. `--tolerance 0` accepts numbers of the same size that are written differently, such as `4.5` and `4.50`. Missing values, dates and text are compared exactly, and so are codes with leading zeros in text files, such as `007`. Without the option, every comparison is exact.

With `--key`, `--tolerance` or `--rename`, dvn reads a delimited file as a table. Each record must have as many values as the first, even if a quoted value spans several lines. A value in quotes equals the same value without them. If a record has the wrong number of fields, `diff` gives its starting line and compares no rows.

**Names of columns** can hold spaces, commas, quotes and anything else. `--key`, `--columns` and `--changed-in` take lists that are written like a line of a CSV file: a name with a comma goes between double quotes, and a double quote inside it is written twice. Put single quotes around the list for the shell: `--columns 'loan,"rate, adjusted"'`. The number of a column, counted from 1, works in place of its name, unless a column is called that. Names are compared exactly, also in capitals and spaces, and the error for an unknown one names a similar column if there is one.

## Storage and CPU options

- `dvn init` selects compact storage and the pinned Gear scanner with a 64 KiB minimum and 1 MiB maximum. In the 64 MiB insertion test, this used 8,453 additional repository bytes. Fixed blocks used 44,536. Select `dvn init --profile fixed` for faster first commits of aligned data. `--storage raw` selects the independent-block control. Both choices apply for the life of the repository.
- `dvn help COMMAND` or `dvn COMMAND --help` lists the options of a command. Options come before `--` and file names after it, so a file may have a name that looks like an option. A value follows its option after a space or `=`. Whatever dvn does not understand changes nothing and ends with exit code 2.
- `--threads`, `--memory` and `--drive` work with every command that opens a repository and with `diff --no-index`, before or after its name. `DVN_THREADS`, `DVN_MEMORY` and `DVN_DRIVE` set the same things, and options win over them. `DVN_AUTHOR` says who commits, as `Name <email>`. Without it dvn takes who Git would take: `GIT_AUTHOR_NAME` and `GIT_AUTHOR_EMAIL`, then `user.name` and `user.email` of Git's configuration. With `DVN_AUTHOR` empty, or without any of these, commits name nobody. By default, dvn uses one worker per logical CPU, up to 64.
- By default, dvn allows half the computer's RAM for its work. A computer with 16 GiB gives dvn an 8 GiB budget. On Linux, a container limited to 4 GiB gives it 2 GiB. dvn allocates memory as needed. If the system cannot report its memory, dvn estimates a budget from the number of workers.
- `--memory 64MiB` limits buffers, queues, read-ahead and caches together. The least is 32 MiB. dvn counts the bytes on their way through the workers, so long chunks slow it down instead of exceeding the limit. Lists that grow with the number of files and chunks come on top: file lists, the chunks of the old version in a commit, diff alignment and the marks for verification.
- `--drive auto|ssd|hdd` says what holds the repository. An SSD gets two packs side by side for commits over 32 MiB if memory allows. A hard disk gets one, written in long pieces. Windows and Linux report the kind of drive. On a Mac with a processor of Apple, the built-in drive is known to be an SSD. Other drives of a Mac and some virtual machines do not report it, and such a drive is treated like a hard disk, so use `--drive ssd` there if it is one. On an SSD, the hard disk setting made first commits 10 to 46% slower.
- Workers read, hash, compress and search for Gear boundaries. Other threads write, checksum and sync the packs. Boundaries from the previous commit are checked in parallel and reused, which `status --exact` and working-tree diffs also do. Small files are shared out whole. IDs and restored files do not depend on any of these settings. What a large file builds on does not depend on them either, so packs differ at most by a few bytes, where one is full earlier. `--device auto` and `cpu` both select the CPU.
- For one record per line, the ordinary text comparison works where chunks differ, through windows of at most 4 MiB on each side, so memory does not grow with the file. A changed stretch of 16 MiB or more is cut into parts where both versions hold the same lines, rows with the same first fields, or rows that agree in every column but the ones that changed, and workers compare the parts side by side. The cuts are looked for where the old lines should be in the new version. If they are not there, because a long block came or went, both versions are read once more and a sample of their rows, the same for every run, shows where they belong together. A cut in the wrong place can make the list longer, never wrong, and the output does not depend on the number of workers or on the memory limit. Where hardly any rows pair, as in a table whose rows came in another order, there are few places to cut, so few workers do the comparing. A zero byte where the versions first differ ends the comparison, so dvn need not read the whole binary file. For delimited text it checks up to 4 MiB beyond a changed stretch for the closing quote of a field that spans several lines. Comparing such records, or using a key, needs both tables.
- `diff --stat` between two commits opens only the manifest pages that differ, plus the old snapshot's leaf pages to count new object IDs. Diff aligns unique anchors and refines repeated-chunk gaps with a bounded Myers search. Byte comparison and sparse patches select a supported CPU vector kernel at runtime. On large, ambiguous gaps the alignment may contain a single replacement. The positional count remains exact.
- `python scripts/package.py` in a source checkout builds a native archive in `dist`, includes third-party notices and verifies the extracted executable by restoring two revisions. Packaging requires Python 3.12 or later.

## Reading a diff

```console
$ dvn diff
modified  loans.csv  rows: 1 added, 1 removed, 1 changed; columns: start added; grade removed (72 -> 106 bytes)
  changed in: rate (1)
  line 1 was taken as the column names; values in columns that came or went are not compared
           !                 ---                +++
  #  line  @@   loan  state  grade  rate        start
  1     3  ->     42  NY     B      4.16->9.99  2021-03-01
  2     4  ---   100  TX     C      3.95
  3     4  +++    55  WA            3.1         2022-05-01
```

The marks are those of the [Tabular Diff Format](https://specs.frictionlessdata.io/tabular-diff), with the number of each change and of its row in front:

| Mark | Meaning |
|---|---|
| `#` | The number of a change, for `--changes` |
| `@@` | The column names |
| `!` | What happened to the columns: `+++` added, `---` removed, `:` moved. This line is there only if something did |
| `+++` | An added row |
| `---` | A removed row, with the number it had in the old version |
| `->` | A changed row. A changed cell reads `old->new`. The arrow gets longer if the row already holds one |
| `...` | Columns that are left out |

- **Width.** The table is as wide as the terminal, or 120 characters in a pipe. `--width N` sets it. Where not all columns fit, the first one and those with changes come first, long values are shortened to the part that differs, and a line says how many columns with changes are missing.
- **Colour.** Every command uses the same colours: green for what is new or in order, red for what is gone or wrong, yellow for what changed or needs a look, bold for what to read first and grey for what can wait. A suggested command that destroys something is red. `--color always` or `never` overrides the choice that dvn makes by itself, which is no colour in a pipe or with `NO_COLOR` set. The words are the same with and without colours.
- **A column that changed in every row** is shown by its first five rows and one line that says so.
- **Nothing shortened.** `--full` gives every column of a change its own line, and `--changes 2 --full` does so for one change.
- The table is for reading. For programs, `--json` gives every changed row with all its values.

## What a new version takes

dvn reuses whole chunks and small edits at the same place. Where rows were inserted or removed, or columns were added, removed, moved or recomputed, a commit compresses a chunk against the chunks that held the same rows before, so only what is new takes space. In a generated table of 79 MB that takes 15 MB to store, 100 inserted rows added 0.03 MB and all columns in another order 1.4 MB. [Measurements](../benchmarks/README.md#tables)

- **Where a commit looks.** In the last version of the same file. The first chunk that is new makes it look for a few short stretches of the new version in the old one: first where they should be, then further away, then in a few chunks from all over the file. In files of many GiB that last step can miss a block that changed places. The places it finds tell where the rest was, also where rows were screened out unevenly or whole blocks came, went or changed places. If hardly anything is found, it stops looking. Rows in another order are mostly stored again, since each chunk then has rows from everywhere. So is content from another file, unless whole chunks of it still match. Random or already compressed bytes are stored as they are.
- **A chunk builds only on chunks that are stored whole,** at most four of them. That keeps reading fast, and it has a price: what a chunk holds beyond the chunks it builds on is stored again when a later version changes that chunk once more. When more than half of a chunk, or two thirds in a table, would be stored that way, the chunk is stored whole instead and later versions build on it. So a file that grows by a little with every commit pays for the rows of its last chunk more than once: in a test of twelve such commits, less than three times the new rows. What a commit pays beyond the new rows is never more than that one chunk.
- **The same commands store the same bytes.** Other limits for threads and memory change at most how chunks are shared out among packs, or in the fixed profile which old block one is tried against. IDs, the log and exported files never differ.

## Tables

Nothing needs to be set. dvn looks at the header of a file, or at its lines, and packs the columns of a table together. A file that it does not recognise, or recognises wrongly, is stored and restored exactly as well and only takes more space.

| Format | Recognised | Stored by its bytes only |
|---|---|---|
| Delimited text: comma, tab, semicolon or bar | Lines with the same number of fields. Quoted values may hold the delimiter | Text without delimiters, JSON lines and fragments of records split over several lines. This affects compression only. `show` and `diff` can still read the record |
| SAS `sas7bdat` | Files written without compression, 32 and 64 bit. Rows that SAS marks as deleted are still in the file, and are left out as SAS leaves them out | Files written with `COMPRESS=`. Their rows have no fixed places |
| SAS transport `xpt` | Versions 5 and 8 with one table in the file. Version 5 is what NHANES and the FDA use, version 8 has longer names. To see that no second table follows, `diff` and `show` read such a file to its end once. In version 5, rows of nothing but blanks at the very end may be what fills up the last record, as SAS takes them. Version 8 counts its rows | Files with several tables |
| Stata `dta` | Versions 102 to 119, which is every Stata. Before version 113, of Stata 8, a file has one missing value, `.` | Long strings (`strL`) are stored apart from the rows. See below for what dvn can read |
| R `rds` | Files of `saveRDS(..., compress = FALSE)`. Their columns lie one after another, so those that did not change are found as they are | Files that R packs, which it does by default |
| Parquet, Excel workbooks, `csv.gz`, zip and other packed files | | All of them: their bytes are already packed |

**Long strings in Stata.** `show` and `diff` read the text if the long-string section fits in 2 MiB and holds at most 65,536 strings. To limit how much memory a row can take, the length in bytes of the longest string times the number of `strL` columns must also fit in 2 MiB. If these limits are exceeded or a string is binary, `show --json` gives `{"not_read":"long string"}` for every cell in the `strL` columns. A table with unread cells has no table ID.

**Packed files hide what stayed the same.** After one more row, most programs write nearly every byte of a packed file differently, and then every version costs as much as the first. If you can choose, keep the file that dvn tracks unpacked: dvn packs it anyway. Where you want packed files, these settings keep the change small:

- **Parquet from Python:** `pq.write_table(table, path, compression="snappy", use_dictionary=[...text columns...], use_content_defined_chunking=True)` with pyarrow 21 or later. A few inserted rows then change a few pages and not all of them. The file gets a little longer. Keep the size of the row groups the same from one version to the next.
- **Gzip:** `gzip --rsyncable`. An edit of a packed CSV file then cost 0.01 MB instead of 4.9 MB.
- **SAS:** `options compress=no;` for the datasets that dvn tracks.
- **R:** `saveRDS(table, path, compress = FALSE)`. After one value changed and one of 3 million rows was removed, the new version cost 1.4 KB instead of 58 MB. The file itself is larger on the disk.

## Publication and recovery

`dvn clone` copies every tag, including those that keep the last copy of a commit. If the source has a detached `HEAD`, the clone starts at that commit with no branch selected. Use `--branch NAME` to select a branch instead. Both rules apply to `clone --bare` too.

In older repositories a branch and a tag could differ only in case. If clone reports `name-taken`, select a different branch for a working clone or rename the conflicting branch at the source. A bare clone needs all local branch names to coexist with the tags.

If recovery reports a missing checkout backup, put the backup back in its original staging directory and run `dvn recover` again. Keep the transaction directory intact until recovery completes.

For `dvn init --bare`, name the actual empty directory. dvn refuses a symbolic link or Windows junction as the destination to keep initialization and clone from writing through a redirected path.

If a transfer fails, `dvn clone` removes an untouched, empty working repository. It leaves a pre-existing destination directory in place. A bare repository, a partial transfer or files added by another program can also remain. Inspect the destination before retrying in an empty directory.

If a file blocks checkout after the transfer, move it to a safe location. To finish a branch checkout, run `dvn pull` in the clone. For a detached clone that has already fetched its history, protect any local work first, then run `dvn reset --hard HEAD` in the new clone. This replaces tracked files and the index.

Leave `.dvn/lock` in place even after an interruption. The operating system releases the lock when the process exits. Replacing the file can let two writers run. If dvn reports that the lock, HEAD or pending transaction changed, stop other writers, run `dvn recover` and check `dvn status` and `dvn log` before retrying. The interrupted command may already have published its changes.

Commit publishes an immutable state through a final atomic HEAD replacement. Readers take a shared OS lock and writers take an exclusive lock. A checkout or revert reconstructs and validates changed files before moving any working file. Its journal records the expected old and new contents, backup locations and intended state. Checkout preflights free space on each affected filesystem. On a separate Unix mount it stages replacements and backups beside the destination, so each rename stays on its filesystem. Recovery also works when the old and new tracked sets differ.

The next repository open recovers an interrupted checkout under the writer lock. `dvn recover` runs this explicitly. If you edited a file after the interruption, recovery checks its contents before rolling back an installation.

dvn checks the staged bytes again just before installing each file. If that check fails after dvn moved the original aside, run `dvn recover` to return the original. Close any program still writing to the files. If recovery reports that a file named `new-N` changed, move the reported file to a safe name outside the transaction directory and run `dvn recover` again. Keep that copy until you have checked it for unsaved edits. If you recreated a file after dvn withdrew an addition, the retry leaves it in place even if its bytes match that addition.

Recovery leaves later edits alone once it has verified or returned the original. If the checkout stopped just before moving an unsaved draft, a further edit can make it impossible to tell whether the original was moved. Keep that edit separately and put the original back before retrying. If a backup went missing after checkout moved the original, recovery can restore the exact bytes from the index or `HEAD` when the file ID matches. For an unsaved draft, put the missing backup or its directory back and run `dvn recover`. Use the same or a newer version of dvn to finish recovery before switching to an older executable.

**If 0.8.0 stopped during checkout**, use the updated dvn for the first open, even for `dvn status`. The old binary can remove a new file that happens to match the intended addition. The updated version leaves ambiguous additions in place. Check `dvn status` afterwards and keep or remove those local files as appropriate.

If you switch back to 0.8.0 during a newer checkout that adds files, it reports an unsupported or corrupt record header. Run `dvn recover` with the newer version before using the older one.

If checkout stopped with files on another volume, mount that same volume at its original path before opening the repository. If recovery reports a missing staging directory, reconnect the drive or put the original folder back and run `dvn recover`. Use the updated version for this step. Versions through 0.9.0 cannot read the new external staging locations while checkout is pending. Completed checkouts remain readable.

If recovery reports an invalid checkout marker, first copy the interrupted repository and working files to a safe location. **For a damaged `withdrawing` marker, preserve the marker and every `new-N` file**, including those staged beside their destinations on other volumes. Without that marker, recovery may discard a staged file that contains a late edit.

After checking the copies, move the reported marker aside and run `dvn recover`. Leave the journal and staged files in place. Creating an empty `prepared` file by hand could tell recovery to remove a file you created independently. With the marker absent, check `dvn status` for additions that recovery left in place.

You may need to intervene if checkout moved a file aside, stopped before publishing and another program then wrote a different file in its place. Recovery changes nothing and names the file. Move that file to a new name and run `dvn recover` to put the original back. Until then `log`, `diff`, `fsck` and `checkout ... --output` still work with a warning, and commands that change the repository exit with code 3.

Keep external writers closed during operations. The scanner checks file identity, length and timestamps before and after reading and once more before commit publication. Several independent files still require a quiescent dataset for a coherent snapshot. The portable path checks assume other processes cooperate during the final rename window.

The repository preserves regular file bytes and relative UTF-8 names. Filesystem metadata, alternate streams, link topology and sparse allocation are outside the stored identity. Historical bytes remain readable after untracking. A separate backup is required for device loss.

## Verification and measurements

The CLI tests drive real processes in disposable directories. They cover the four-commit workflow, overwrite/delete/export, cross-file reuse, concurrent commits, corrupt payloads, dirty worktrees, missing files, untracked collisions, read-only files, replayed byte edits, recovery after individual checkout renames and edits made between a crash and recovery. Test builds enable a fault-injection feature through a dev dependency. Normal release builds omit it.

Core tests feed mutated records to every parser, flip each byte of a pack and its index, check fixed and Gear boundaries against fragmented reads, page sharing across multiple levels, malformed records and patches, SIMD tails, and alignment against an independent LCS oracle. CLI tests recover sparse delta chains across interrupted compaction, and check that changing worker count or storage encoding preserves file IDs.

The workspace has been tested on Windows x86-64 on NTFS and Ubuntu x86-64 under WSL. The 1,000-generation history benchmark recovered four sampled revisions after compaction. A metadata-only test built and traversed a logical 1 TiB manifest. Additional tests restored two revisions beyond 4 GiB and exercised low-space refusal and interrupted checkout across Linux mounts. Apple arm64 has a cross-target compilation check and a native CI job. Files are synced before publication, Unix syncs directory entries and Windows requests write-through renames. Power-cut durability and network filesystems require separate validation.

Every repository has format 1. Its header records the chunk profile and whether storage is compact or raw, both chosen at `init` and kept for the life of the repository. Repositories stream manifests as immutable 256-way pages. The lookup cache takes about a twentieth of `--memory` and at most 64 MiB, plus a prefix table per active pack. Up to eight open pack handles serve interleaved delta and base reads. Verification marks reachable objects and delta bases with one bit per pack entry. 

## Experimental and missing parts

- **CUDA backend.** `cargo build --release -p dvn-cli --features cuda` adds `commit --device cuda`. It loads the installed NVIDIA driver at run time and gives the same IDs as the CPU. It did not make commits meaningfully faster, so `auto` uses the CPU and the packaged release leaves it out. After changing `dvn-cuda/src/kernel.cu`, run `python scripts/build-ptx.py PATH_TO_NVRTC_LIBRARY`.
- **Clone-backed storage** is not built. `dvn-bench clone` compares it with copies and dvn on a volume that supports block cloning. None was available.
- **Packed patch descriptors and content-defined manifest pages** are not built. Storage growth meets its target without them.
- **Whole-tree checkout across a file-to-directory change**, such as `data` becoming `data/part.csv`, is refused. Export the files you need with `--output`.
