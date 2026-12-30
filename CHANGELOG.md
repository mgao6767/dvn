# Changes

dvn follows [semantic versioning](https://semver.org). Before 1.0, a minor version may add a repository format or change [the interface](docs/interface.md). New versions keep reading the older formats.

Up to 0.3.0 the program was called rdv. This file uses the name dvn throughout: where it says `dvn` for 0.3.0 or before, the command of that release was `rdv`, its folder `.rdv`, its lock `rdv.lock` and its variables `RDV_...`.

## Unreleased

- **Reject incomplete HTTP pushes.** A connection that ended between messages could still delete a branch. The receiver now checks the declared request length before it updates references or accepts a chunk batch.
- **Check the checkout marker before recovery.** A damaged `prepared` file could cause recovery to remove an independent file that matched a planned addition. Recovery now stops with the journal intact if the marker contains data, is a directory or is a link.
- **Keep checkout recovery pending when a drive disappears.** Recovery could report success while the only backup was on a disconnected drive. New checkouts record the device and directory used for external staging. Finish interrupted cross-filesystem checkouts with the updated dvn before using an older version.

## 0.9.0 (2026-12-30)

### Recovery and working files

- **Keep independent files during checkout recovery.** Recovery leaves ambiguous additions from interrupted 0.8.0 checkouts in place. New checkouts record when staging finishes and remember a rollback across retries. [Use the updated dvn for recovery](https://github.com/mgao6767/dvn/blob/v0.9.0/docs/guide.md#publication-and-recovery) before switching back to 0.8.0.
- **Leave new files alone after a rename.** Export, pack repair and staging could delete a file that another writer created under a temporary name after dvn had finished using it. Cleanup now stops when each file reaches its destination.
- **Protect existing files during updates.** Git setup, metadata, tags and `dvn.lock` updates leave a pre-existing file alone if its name collides with a temporary file.
- **Keep rebase plans private.** Interactive rebase creates a fresh temporary file for each plan. An invalid editor command no longer leaves commit subjects behind.
- **Compare unresolved files.** `dvn diff -- data` and `dvn diff -- "data/*.csv"` now report conflicts under that folder even if the working file still matches our side. The JSON summary counts an edited, unresolved file once. The same patterns work with `diff --ours`, `--theirs` and `--base`, and with `restore --ours` or `--theirs`.
- **Commit many small files.** dvn checks several paths at once and reuses their lengths to schedule the scan. It still reads every tracked byte during a full commit.
- **Stash a selection.** `dvn stash push -- "*.csv"` now accepts the same patterns as `add`. Use `-u` to include matching untracked files. Other files keep their staged and working versions.
- **Force-adding a folder.** In standalone repositories, `dvn add -f -- data` now includes ignored files under `data`, just as Git does. Use an explicit filename to include only that file. A plain `dvn add data` still respects `.dvnignore`.

### Git history and transfers

- **Protect local corrections before the next commit.** If replacing a Git merge's lock would leave earlier saves protected only by the reflog, dvn stops with `unprotected-corrections` and suggests a tag. Create the tag and retry. Existing published IDs stay the same.
- **Data saved during a Git merge.** `dvn log` and `dvn push` keep the corrections saved while a merge was open, even if the last correction restored the original bytes. In 0.8.0 a co-author could receive the right file but miss earlier corrections. Already shared merges keep their IDs. If you used 0.8.0 to share a merge, [protect missing corrections](https://github.com/mgao6767/dvn/blob/v0.9.0/docs/git.md#corrections-saved-during-a-git-merge) in the original clone before the next data commit.
- **Fetch only what changed.** When the remote branches are up to date, `dvn fetch` skips the history request. It still checks `dvn.lock`, picks up new tags on those branches and honours `--prune`.
- **Skip unnecessary push requests.** If the branch and requested tags are already up to date, `dvn push` stops after reading the remote's references. `-u` still sets the upstream. A tag that conflicts with a remote branch is refused before any data is sent.
- **Report a stale HTTP force push before storing records.** If another push moved the branch, the server reports `remote-changed` even when writing the incoming records would fail.
- **Keep unrelated files when transfers finish.** Fetch, push and remote repair now remove only recognised records or packs from their temporary directories. They leave links and nested directories alone.
- **Recover interrupted transfers with `dvn gc`.** Fetch and push now stage incoming records in the receiving repository. If the process exits early, garbage collection can remove the records. An unknown file or link keeps the entire directory in place.
- **Run transfers concurrently.** Transfers in the same process no longer compete for a directory name based on the clock. An interrupted HTTP push or whole-pack download releases its temporary file when the process exits.
- **Shorten the writer lock during transfers.** Fetch and push write temporary records directly. The receiver still verifies and syncs the copies it keeps before moving a branch.
- **Use fewer temporary files during transfers.** Fetch and push keep small file records and pages in memory within the existing budget. HTTP pushes also buffer incoming requests. Larger requests and excess records spill to disk.
- **Large repositories.** `dvn reflog expire --all` reuses parent records across branches while checking each branch's history separately. Commits and transfers now limit queued metadata by size as well as count, using the existing memory budget.

### Tables and comparisons

- **Follow fixed-width IPAC observations.** `show`, `diff` and `log --key` read aligned IPAC headers, column-specific missing values and literal bars in captions. Existing [table IDs](https://github.com/mgao6767/dvn/blob/v0.9.0/FORMAT.md#table-ids) stay valid. `show --table-id` notes when the ID describes the original delimited interpretation.
- **Nested Parquet values.** `dvn show` and `dvn diff` read lists of lists, lists of records and records containing lists. A missing list, an empty list, a missing record and a record whose fields are all missing remain distinct.
- **Compare large tables by key.** `dvn diff --key` hashes each row once. When the notes or paired positions exceed their memory allowance, dvn sorts them using temporary disk space. A counts-only comparison with `--limit 0` saves space by counting additions and removals as keys meet. Duplicate checks still cover the whole file.
- **Follow one file with `dvn log --key`.** A directory or wildcard could give a misleading empty history. Supply the exact path, even for a deleted file. Ordinary `log` still accepts folders and patterns.
- **Follow a key through large tables.** `dvn log --key` reuses matches and misses in unchanged blocks of fixed-layout rows during one search, even when columns move and later return to their old positions. It still counts every occurrence, including duplicates in repeated blocks. Text keys keep their leading zeros.
- **Parquet keys.** `dvn log --key gvkey=001004,fyear=2020 -- panel.parquet` now follows a row by two or more columns. It previously reported a read error even for a valid file. During a search, dvn can skip decoding unchanged key columns in a row group. For a key of firm, year and venue, a change in venue alone need not repeat the search where the firm and year already ruled out a match. It still checks for duplicates and reads the selected values from each version.
- **Feather keys.** `dvn log --key` searches the key columns directly, without constructing every row. It keeps the last batch for display when the match is there.
- **Read delimited rows across chunks.** A UTF-8 byte order mark split across chunks could make a quoted newline end the record early. `dvn log --key` now scans delimited rows without building a separate index of their positions.
- **Delimited text.** A measurement such as `6"` could hide the next column from `show` and `diff --changed-in` or make `log --key` reject the file. All three now recognise a literal quote when that restores the expected number of fields. Existing table IDs are unchanged.
- **Read the same table from disk and history.** `show` and `diff` recognise HDF5 superblocks in the first MiB even when a storage chunk ends before the signature.
- **Read changed files once for a summary.** `dvn diff --stat` reuses the chunks found while hashing working files. In the Rust library, stopping a diff callback at the first file leaves later files unread.

### Rust library

- **Reuse an open repository after a failed operation.** A cancelled amendment no longer replaces the parent of the next commit. Merges keep both parents, and a rejected revert cannot label the next reflog entry. The Rust library restores temporary limits even if a callback panics.
- **Root path in the Rust library.** Passing the result of `Repo::pathspec` for the repository root to `Repo::log` now finds the same changes with and without a commit graph. The CLI already handled `dvn log -- .` separately.
- **Interrupted staging in the Rust library.** If an application catches a panic from the progress callback passed to `Repo::add`, the open repository keeps its previous index. A newly added path could previously remain tracked in memory even though the index on disk was unchanged.

## 0.8.0 (2026-12-28)

- **Share a Git branch's data history.** With `dvn.lock`, `dvn push` sends the current Git branch's data commits, including earlier files, messages and both parents of merges. `dvn fetch` updates remote-tracking names without changing files. `dvn checkout --lock` restores the exact inputs. Hooks stay offline. `HEAD` and `dvn log` follow the checked-out history. A lock can now include a commit ID in a comment. File and data IDs stay the same. See [upgrading older projects](https://github.com/mgao6767/dvn/blob/main/docs/git.md#projects-started-before-08).
- **Follow one observation.** `dvn log --key loan=2 --columns rate -- loans.csv` shows the commits that changed the rate of loan 2, even if the rows moved. The JSON for each matching commit includes the old and new values. A lookup checks for duplicate keys even when the first row matches.
- **Check inputs before a run.** `dvn status --exit-code git:HEAD` checks the files against the lock committed with the code. `dvn status --exit-code` checks the working lock. Both read the files even when sizes and times match. A lock that gives the wrong size for a matching file ID no longer passes the check in a repository.
- **See branches and merges.** `dvn log --graph` draws the history beside each commit. Combine it with `--oneline` for a compact view. Like Git, `dvn log -- FILE` follows the parent that supplied the file when a merge kept one side unchanged. With `--key` the same rule applies to the selected values.
- **Review divergent branches before merging.** In standalone projects `dvn pull` now fast-forwards by default. If both sides have commits, it fetches and stops. Scripts that intend to merge should use `dvn fetch` followed by `dvn merge origin/main`. A pull refuses a branch missing from this fetch.
- **Review a branch.** `dvn log main...topic` lists the commits unique to either branch. `dvn diff main...topic` compares the merge base with `topic`. A short commit ID takes `^2` and `~N` just as a branch name does. `dvn log --oneline` shows the branches and tags of Git.
- **Select files and revisions as in Git.** `checkout -- PATH` restores the staged bytes. `add -A -- PATH` stays within that path. Use `.` or quoted patterns in path lists, `@{u}` for the upstream, `@{-1}` for the previous checkout and `ORIG_HEAD` after a reset, merge or rebase. A malformed revision gives an error.
- **Follow and combine branches.** Starting a branch at a remote branch sets its upstream. `branch -d` checks that upstream first. Edits follow unambiguous byte-for-byte moves and a merge can combine several common ancestors. Rebase checks its arguments before switching and skips exact changes already upstream. An empty cherry-pick waits for `--skip` or `--abort`. A standalone revert can undo the first commit.
- **Keep a branch's reflog when renaming it.** `dvn branch -m` preserves earlier entries under the new name and records the rename, as in Git.
- **Walk long histories faster.** `dvn log --oneline -n 5` can stop after the first five entries. Revision ranges and merge-base searches stop once all lines meet. `clone`, `fetch` and `gc` build a local commit graph in layers. When you ask for the history of a file, dvn can skip snapshots where the file could not have changed.
- **Keep large histories responsive.** Commit generations guide ancestry checks. A shared index locates chunks across packs, and cleanup groups smaller packs while preserving delta order. Git lock reads and remote tag updates run in batches. Reopening an interrupted push or fetch completes the tags of the published state.
- **Check history before cleanup.** `fsck` and `gc` report damaged commits even when only a tag or reflog entry keeps them. Verification checks each distinct tree once, and cleanup reuses the list of objects to keep. `status` counts commits ahead of and behind the upstream branch with the same walk as `log main...topic`.

## 0.7.1 (2026-12-28)

- **Parquet and Feather.** `show`, `diff` and `show --table-id` now read Brotli-compressed Parquet pages and common lists, structures and maps in both formats. Nested values appear as compact JSON text. A missing list, `[]` and `[null]` are distinct. Parquet keeps its column paths, with a separate column for each member and for the keys and values of a map. Feather keeps each map as a list of pairs in order, including repeated keys. Unsupported layouts still say which columns were skipped.
- **Excel and R.** In `.xlsx` files, leading and trailing blanks in text survive even when the writer omits `xml:space="preserve"`. Recompute table IDs for affected workbooks. dvn also reads empty data frames that pyreadr writes without row names.
- **`dvn commit -a` with Git.** If no tracked file changed, dvn now warns about new files that neither program tracks. It leaves out files ignored by Git or by `.dvnignore`. As before, use `dvn add` for a new file.
- **NetCDF.** `show` and `diff` check every code in `missing_value` before applying the scale and offset. In 0.7.0 a second code could appear as a measurement, and a change to the list could go unnoticed. Single-precision packing now follows the precision of each operation. Recompute table IDs for affected files. File IDs and stored versions are unchanged.
- **FITS and NetCDF.** Two missing codes or two samples with a zero scale can give the same reading. `diff` no longer counts a change between them as a changed measurement.
- **HDF5.** A dataset with a null dataspace contributes no rows. It no longer prevents dvn from reading the other datasets in the file.
- **Sparse MATLAB matrices.** `diff` skips runs of implicit zeros and can list a page of additions or removals without expanding the whole matrix. A file of a few hundred bytes could take minutes to compare.
- **`diff --key`.** When many rows repeat a key, dvn can count repetitions in batches. It can tell that a variable name alone does not identify a sample without sorting every position in the array.

## 0.7.0 (2026-12-27)

`dvn show` and `dvn diff` now read scientific arrays and images. You can see which variable changed in a MATLAB workspace or which pixels changed in an image. Existing repositories need no conversion.

- **MATLAB.** Compare variables in [MAT-files](https://github.com/mgao6767/dvn/blob/v0.7.0/docs/guide.md#matlab-workspaces) by name and one-based index, including sparse and complex arrays, text, cells, structures, tables and stored class properties. dvn can show a saved function's description and captured values without running it.
- **Scientific arrays.** `dvn show` and `dvn diff` read [NumPy arrays, FITS images, NIfTI volumes and MRC maps](https://github.com/mgao6767/dvn/blob/v0.7.0/docs/guide.md#scientific-arrays). FITS and NIfTI measurements include scaling, and `.nii.gz` works directly. Storage and checkout are unchanged.
- **Several arrays in one file.** `show` and `diff` match [NumPy archives, HDF5 datasets, NetCDF variables and FITS images and tables](https://github.com/mgao6767/dvn/blob/v0.7.0/docs/guide.md#several-arrays-in-a-file) by name and coordinates. The readers include structured fields, strings, complex values, NetCDF packing and missing codes, tile-compressed FITS images, NIfTI-2 and gzip-compressed MRC maps.
- **Memory.** By default, dvn can use up to half the machine's RAM for buffers, caches and readers. On Linux it respects the container's memory limit. Use `--memory` or `DVN_MEMORY` to set a different budget. Large numeric arrays in MATLAB, HDF5 and NetCDF-4 files can be read in sections.
- **Numeric comparisons.** `diff --tolerance` could hide a change when two decimals rounded to the same floating-point number, or when a large reading increased the allowance for rounding. It now compares written decimals directly and keeps the tolerance absolute.

## 0.6.2 (2026-12-27)

This release fixes cases where untracking a file, popping a stash or pulling a Git project could lose staged data. It also catches edits that leave the file size and time untouched. If stored data is damaged, `dvn fsck --repair` can now restore it from a working file or a remote. Existing repositories need no conversion.

### Keeping staged work

- **A lock brought in by Git** can no longer discard files staged in dvn or end a merge, cherry-pick or rebase. Even a change of configuration could clear the index in 0.6.1. Move the incoming `dvn.lock` aside, finish the work in dvn and put the lock back. The [Git guide](https://github.com/mgao6767/dvn/blob/v0.6.2/docs/git.md#when-git-brings-in-a-lock) gives the steps.
- **`dvn rm --cached`** refuses with `pending-changes` if the staged version is missing from both the last commit and the working folder. In 0.6.1, editing or deleting a file after `dvn add` and then untracking it could lose the staged version. The same check applies to `Repo::track` when it stops tracking a file.
- **`dvn stash pop`** leaves the stash and the working files alone if dropping the stash would lose a version kept only in its index. Use `dvn stash pop --index` to bring back both versions, or `dvn stash apply` to keep the stash.
- **`dvn stash -p`** now asks about an edit that is only in the index, even when the working file matches the last commit again. With `-u`, it asks just once about a staged removal and a new file at the same path.

### Checking what changed

- **CSV and other delimited text.** `show` and `diff` keep a quoted note that spans several lines in its own column. Previously a change inside the note could appear in a different column, or look like a row added or removed. The line number is where the record starts. `diff` also reports changes to quoting and line endings when the values stay the same. Existing table IDs stay the same.
- **SPSS row counts.** When comparing rows by key, dvn checks that the rows can fit in the file before setting aside memory for them. An impossible count in a damaged file could exhaust memory.
- **Stata long strings.** `dvn diff` now counts changes to text in `strL` columns, even when the rows still point to the same place in the file. `show` reads the text and includes it in table IDs. Binary data and sections beyond the [reader's limits](https://github.com/mgao6767/dvn/blob/v0.6.2/docs/guide.md#tables) still give `not_read`. Storage and checkout are unchanged.
- **`dvn add` and `dvn stash`** now read the selected files even when their size and modification time match the index. In 0.6.1 a script that rewrote a value and preserved the file time could leave the old value staged. Repeating `add` on unchanged data costs a read and stores no duplicate content.
- **Edits that keep the file size and time** now stop `rebase` and appear in `stash -p`. With nothing staged, `commit` checks for such edits before reporting `unchanged`. A commit of staged changes still takes the staged bytes without rereading the working file.
- **`dvn status --lock`** now checks the bytes with or without a repository. Previously a changed file could pass `--exit-code` if it kept its size and time. `checkout --lock` and `git on` now detect that edit too. Plain `dvn status` still has a quick check and `--exact`.

### Checking and repairing stored data

- **`dvn fsck`** now names damaged files even before the first commit. It shows `:index` for a version that is only staged. A check alone changes nothing.
- **`dvn fsck --repair`** looks for matching bytes in working files. With `--from origin` it asks that remote for any chunks still needed. A bare repository can use the remote too. dvn checks the whole repair before replacing a pack. It leaves the working files, index and branches alone. Repair needs readable pack indexes, headers and footers and cannot reconstruct a missing pack.
- **Reusing stored data.** `add` and `commit` now check chunks they reuse. A fetch or push checks the receiving repository's copies before moving a branch to a new commit that needs them. A stash or checkout checks the saved copy before giving up working files.
- **Interrupted removals.** If `dvn rm` stops halfway through a list of files, reopening the repository brings the files and the index back into agreement.

### Removing old data and citing versions

- **`dvn forget` and the index.** After forgetting a version, a path reset, a staged restore or `stash pop --index` could put its ID in the index without the data. A forced checkout could do the same if a matching file was on disk. The next `fsck` then reported damage. These commands now refuse with `forgotten` before changing the index, the working files or the stash. A new stash also refuses to take the last working copy of forgotten content.
- **`dvn forget` preview.** The preview identifies local branches and staged files that keep old versions and lists the stash entries that would lose them. In 0.6.1 it could attribute a copy to `dvn.lock` even in a project without a lock. The JSON answer adds `stashed` lines.
- **File and data IDs agree across chunk profiles.** In repositories made with `dvn init --profile fixed`, `dvn log` now gives the same data ID as in a default repository with the same paths and bytes. `dvn diff --json` and the Rust library give the same file IDs too. In a script that saved IDs from a fixed repository with 0.6.1 or earlier, read them again before comparing. Old `data:` revisions still work. No stored object or commit changes.
- In a fixed repository, computing these IDs can read the files from history. `dvn forget` keeps the IDs when it removes the content. If an older dvn removed it or a clone has only the file record, dvn can still recover the default ID up to 64 KiB. For larger files without a saved ID, the log marks the original fixed ID. The JSON fields `data_profile`, `old_id_profile` and `new_id_profile` say `fixed` where this happens.

### Installation

The [PyPI page](https://pypi.org/project/dvn/) uses the README with links to the files of this release. The download archives include the images and reference files linked from the guides. Building a package tests the program outside the Git checkout so that `dvn init` leaves the project's Git excludes alone.

## 0.6.1 (2026-12-26)

This release fixes cases where a stash, restore or interrupted cherry-pick could lose work. If you use 0.6.0, upgrade before using these commands.

[Try it with two sample Stata files](https://mgao6767.github.io/dvn/recipes/compare-two-stata-dta-files/). Both have eight observations. See which one disappeared, which one arrived and which value changed. You need neither Stata nor a repository.

- The guide uses the same `add` and `commit` commands on every run of a script. It shows how to compare staged changes, choose a file version from the log and restore a missing file without discarding staged work.

- **`dvn commit`** says which branch has the version. On no branch it warns and tells how to keep the work. If `-a` finds no changes and there are untracked files, it names them and suggests `dvn add`.
- **`dvn symbolic-ref --short HEAD`** prints the branch and fails on no branch, so a script can check before it stages and commits a file.

- **`dvn restore DIR`** leaves unmerged files alone. In 0.6.0, if every file in the folder was unmerged, it could restore every file in the repository, losing edits inside and outside the folder.
- **`dvn stash`** keeps the index as it was until the entry is saved. In 0.6.0, if a file was staged and then changed again, a stash that was refused or interrupted could leave the later version staged in place of the earlier one.
- **`dvn stash`** takes a staged removal even when the file was the last one tracked or the only one named.
- **`dvn cherry-pick --abort`** leaves changes to other files alone. In 0.6.0, if a cherry-pick stopped at one file, ending it with `--abort` could undo changes to another file that were there before the cherry-pick began.
- **`dvn stash push PATH`** takes only the files named, also when they differ from the last commit in the index alone. In 0.6.0 it could then put other files back as the last commit had them, losing changes that were staged and were not in the stash.
- **`dvn stash apply --index` and `dvn stash pop --index`** keep what is staged for other files. In 0.6.0 they took those files out of the index even where the working file had changed again.

## 0.6.0 (2026-12-26)

dvn now works as Git does: branches, an index, merges, other repositories over a folder, `ssh` or HTTPS, and `commit --amend`, `reflog`, `cherry-pick`, `rebase` and `stash`. Without `dvn git on`, `add`, `commit` and plain `diff` changed what they do, as told below. A repository of 0.5.0 opens as it is; once it has a second branch, 0.5.0 no longer opens it. With `dvn git on` nothing changes.

What the design left for later is here: **`dvn commit --amend`, `dvn reflog`, `dvn cherry-pick`, `dvn rebase` and `dvn stash`**, each with the words and the options of Git. They rest on the merge by file: nothing is ever written into a file that both sides changed, so a cherry-pick or a rebase stops at such a file as a merge does, and a stash that meets one applies nothing.

- **`dvn commit --amend`** replaces the last commit by a new one with what is staged, or with `-a` every tracked file as it is. Without `-m` it keeps the message. The commit keeps who made it and gets a new time. The one that it replaces stays in the repository while the reflog names it.
- **`dvn reflog`** lists where `HEAD` was, the newest first: every commit, switch, reset, merge, cherry-pick, rebase and revert. `HEAD@{N}` and `@{N}` are revisions, so `dvn reset --hard HEAD@{1}` undoes the last move. A commit that no branch leads to any more is kept, by `gc` too, while an entry names it. `dvn gc` lets entries go after 90 days, or after 30 if the branch does not come from their commit, as Git does, and `dvn reflog expire --expire=now --all` lets all of them go at once. The reflog is the file `.dvn/logs/HEAD`, with one file in `.dvn/logs/heads` for each branch, which earlier versions pass over. A repository that follows Git keeps none.
- **`dvn cherry-pick COMMIT...`** applies what commits changed, each as a new commit after `HEAD` with the message and the author of its commit. `A..B` names the commits that lead to B and not to A. A commit whose changes are here already is passed over. A commit with two parents is refused.
- **`dvn rebase [--onto NEWBASE] [UPSTREAM [BRANCH]]`** puts the commits of the branch after another commit and then moves the branch to the last of them. Without UPSTREAM it is the branch that this one follows. Until the end the branch names its old commits, so `--abort` is always a way back, and afterwards the reflog is. Merges are left out, as in Git: what they brought in is applied commit by commit.
- **A cherry-pick or a rebase that meets a file changed on both sides stops there** with exit code 1. `dvn status` says how far it is and lists the file as unmerged, `dvn diff --theirs` and `dvn restore --theirs` work as in a merge, `dvn add PATH` settles it, and then `--continue` goes on, `--skip` passes over the commit, and `--abort` goes back to the start. Each step is one state of the repository, so a crash between two commits leaves a sequence that goes on or back. While one is open, a switch, a merge, a reset, a stash and another sequence stop with `cherry-pick-in-progress` or `rebase-in-progress`.
- **`dvn stash`** puts aside what the index and the tracked files hold beside the last commit, and makes both what the commit has. `-u` takes the files that are not tracked as well, and `-m` gives the entry a message. `list`, `show`, `apply`, `pop`, `drop`, `clear` and `branch NAME` are as in Git, and an entry is `stash@{N}` or N. An entry is brought back by file. If a file changed in the entry and in the commits since, nothing is applied and the answer is `conflict`: `dvn stash branch NAME` goes on where the entry was made. Entries are commits that the state names, so `gc` keeps them and `fsck` reads them.
- With `dvn git on` all five answer `follows-git`: Git has the commits and their order there, and the data follows.
- **The state has two new parts**, 5 for a sequence that is under way and 6 for the stash. 0.5.0 refuses a repository while it has one of them, as it refuses any repository with more than the branch `main`.
- `dvn status --json` has `sequence`, `applied`, `left` and `stopped` on its last line while a cherry-pick or a rebase is open, and `dvn commit --json` has `amended` with the commit that was replaced.
- **`dvn rebase -i`** opens the list of the commits in your editor, as Git does and with the editor that Git would take (`GIT_SEQUENCE_EDITOR`, `GIT_EDITOR`, `VISUAL`, `EDITOR`). Each line is `pick`, `reword`, `edit`, `squash`, `fixup` or `drop` and a commit, and the lines can be put in another order. After `reword` and `edit` the rebase waits: `dvn commit --amend` changes the commit and `dvn rebase --continue` goes on. Its answer ends with `paused` then. A commit that is already what the rebase would make is left as it is, with its ID.
- **Each branch has a reflog of its own**, beside the one of `HEAD`. `dvn reflog BRANCH` lists it, and `BRANCH@{N}` is the commit that the branch was at N moves ago, so `dvn reset --hard main@{1}` undoes the last move of `main` wherever `HEAD` has been since. `dvn reflog expire` and `dvn gc` treat them as the one of `HEAD`, and `expired` counts the entries of all of them.
- **`dvn stash push PATH...`** puts aside only the files and folders that are named, and leaves all else as it is, staged or not. **`dvn stash -p`** asks for each changed file whether to put it aside, with the answers of Git: `y`, `n`, `q`, `a`, `d` and `?`. A file is the smallest piece that dvn stashes.
- **`dvn pull --rebase`** (`-r`) puts the commits of the branch after those that came, and a pull then never makes a merge. **`dvn push --all`** sends every branch. **`dvn clone -b BRANCH`** starts on another branch than the one the other repository is on. **`dvn switch -`** goes back to where `HEAD` was before. **`dvn status -sb`** starts with the branch, what it follows and how far ahead and behind it is, and **`dvn branch -v`** is accepted: the list has the commits already.
- New names of errors: `cherry-pick-in-progress`, `rebase-in-progress`, `no-cherry-pick`, `no-rebase`.
- The hint after leaving a commit on no branch now ends `dvn gc removes it once the reflog lets it go`, and `dvn gc` says how many commits only the reflog keeps, with `held_commits` in its `--json` answer.

dvn takes the model of Git, one step at a time. The fourth step is other repositories. **`dvn clone`, `dvn fetch`, `dvn pull` and `dvn push` take commits from one repository to another**, with the words and the defaults of Git: the remote `origin`, and for each branch the branch that it follows. A remote is a repository in a folder that this computer reaches, on its own disk or on a network drive, given by its path or by `file://` and the path, or a repository on another machine that `ssh` reaches, or a web address. Nothing travels by itself, and there is still no server to run.

- **`dvn init --bare DIR`** makes a repository without working files, for several people to push to. It is the folder that `.dvn` is elsewhere, by itself. `status`, `add`, `commit` and whatever else needs working files answer `bare-repository` there. `log`, `branch`, `tag`, `fsck`, `gc`, `forget` and the exports of `checkout` work. `dvn init DIR` now takes a folder as well.
- **`dvn clone PATH [DIR]`** makes a repository from another one, with the profile and the storage of its source, every commit of its branches, and the files of the branch that the source is on. The clone knows the source as `origin` and its branch follows the one there. `--bare` makes a clone without working files that has the branches of the source as its own.
- **`dvn fetch [REMOTE]`** copies the commits that are missing with their files, checks every chunk against its ID, and then moves `REMOTE/BRANCH` for all branches in one step. No working file and no branch of yours changes. It also brings the tags of those commits whose names are free here. `--all` fetches from every remote, and `--prune` drops the names of branches that are gone there.
- **`dvn pull`** fetches and merges the branch that yours follows, as `dvn merge` does, unless `--rebase` is given. `--ff-only` refuses unless the branch can move forward. A file that both sides changed is unmerged as in any merge, the exit code is 1, and the commit of the merge has the message of Git, `Merge remote-tracking branch 'origin/main'`.
- **`dvn push`** takes the writer lock of the other repository, copies what it lacks, and moves its branch only forward. If the branch there has commits that are not here, the push stops with `not-fast-forward`, and `--force` moves it all the same. `-u` lets the branch follow the one that it is pushed to, `--tags` sends every tag, and `--delete` removes the branch there. A branch that the other repository has its working files on is not moved: `branch-in-use`.
- **`dvn remote`** lists the remotes, `-v` with their addresses. `add NAME PATH`, `remove`, `rename` and `set-url` change them. A path is kept in full, so it means the same in every folder. Git keeps a relative path as it was typed.
- **A remote can be on another machine**, as `ssh://[USER@]HOST[:PORT]/PATH` or `[USER@]HOST:PATH`, the two forms of Git. For the length of one command, `ssh` starts a second dvn on the other machine and the two talk, so the other machine needs dvn and an account that you can log in to, and nothing else: no service runs and no port is opened. Clone, fetch, pull and push do the same as between two folders, with the same checks and the same answers, and a connection that breaks leaves both repositories whole. The side that receives asks for what it lacks, files every record under the ID of the bytes that came, and reads every chunk back before its pack has a name. A small change to a large file travels as the small record that it is stored as. What `ssh` starts there has the two names of Git: `dvn upload-pack PATH` for a fetch or a clone, which only reads, and `dvn receive-pack PATH` for a push. So a key that the other machine binds to `dvn upload-pack PATH` can fetch and cannot push: `read-only`. `DVN_SSH_COMMAND` gives the `ssh` command with its options, such as `ssh -i KEYFILE`, as `GIT_SSH_COMMAND` does for Git, and `DVN_SSH` names another program alone. `DVN_REMOTE_DVN` names the program on the other machine if it is not `dvn` on the path there. [docs/protocol.md](docs/protocol.md) has every byte, as version 1 of a protocol that later versions keep speaking, and a test pins one of each message.
- **A remote can be a web address**, `https://HOST/PATH`, to clone, fetch and pull from. dvn reads the files of the repository as any web server gives them out, as Git does over its "dumb" HTTP transport, so a published repository needs a static web host and no program there. It asks for the records that are missing by their IDs and for the parts of the packs that hold the chunks it lacks, with `Range`, and checks every record against its ID. Such a server takes nothing, so `push` answers `read-only`. The next entry is for a server that takes a push. A working folder is an address as well, through its `.dvn`. [protocol.md](docs/protocol.md#over-https-the-files-themselves) has the requests.
- **`dvn push` works over HTTPS** where the web server starts dvn for a request, as it starts `git http-backend` for Git's smart HTTP. The new hidden command `dvn http-backend` is that CGI program: Apache, or nginx with fcgiwrap, starts it for one request and it ends with the request, so no service of dvn runs and dvn opens no port. It reads `DVN_PROJECT_ROOT`, below which the repositories are, and the variables of CGI. Everybody who reaches it may fetch, and a push is taken only from a login that the web server has checked (`REMOTE_USER`), which is the rule of Git, or with `DVN_HTTP_RECEIVE=1`. A client asks a web address first whether a dvn answers there, and reads the files as before if none does. The messages are those of the protocol over ssh, one exchange in each request. Since nothing is held between two requests, the request that moves the branch decides everything again under the writer lock, and with `--force` or `--delete` it also checks that the branch is still where the client saw it: otherwise the new error `remote-changed` (exit code 3) says that somebody else pushed in between. Chunks travel in requests of at most about 64 MiB, and a push that ends early has moved nothing and sends only the rest when it is run again. [protocol.md](docs/protocol.md#over-https-a-program-that-the-web-server-starts) has every request.
- **A web server that asks for a login gets the one that Git keeps.** On an answer 401, dvn runs `git credential fill` for the host, sends the login as Basic authentication, and then `git credential approve` or `reject`, so the credential helper of Git serves both programs and dvn stores no password. The login goes over `https` only, and over `http` to this machine alone. It is never printed. Without Git, or without a login in it, the new error is `login-required`, and a login that the server does not take is `login-refused` (both exit code 5). This holds for a repository whose files a web server gives out behind a login as well. Before, an answer 401 was `remote-failed`.
- A web server that knows no `Range` gives a whole pack, and dvn now takes of it no more than the length that the index of the pack gives. More than that is damage (exit code 4). Before, such an answer was written to the disk for as long as it came.
- **`info/tags`** in a repository lists the tags in one file, since a web server lists no folder. dvn keeps it with every change, earlier versions pass it over, and **`dvn update-server-info`**, named as in Git, writes it for a repository whose tags an earlier version changed.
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
- **`dvn reset`**, as in Git: `--soft REV` moves the branch and leaves what was committed since staged, `--mixed`, which is the default, also makes the index that of the commit, and `--hard` the working files too. `dvn reset [REV] -- PATH` changes only the index. A commit that no name leads to afterwards is named with the command that keeps it.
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
