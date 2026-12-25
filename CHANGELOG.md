# Changes

dvn follows [semantic versioning](https://semver.org). Before 1.0, a minor version may add a repository format or change [the interface](docs/interface.md). New versions keep reading the older formats.

Up to 0.3.0 the program was called rdv. This file uses the name dvn throughout: where it says `dvn` for 0.3.0 or before, the command of that release was `rdv`, its folder `.rdv`, its lock `rdv.lock` and its variables `RDV_...`.

## Unreleased

- **Versions travel between repositories.** `dvn bundle --output FILE` writes commits with all of their content into one file, and `dvn import FILE` adds them to the commits of another repository. `dvn remote add NAME FOLDER` names a folder that several repositories reach, `dvn push` sends the commits that it does not have, and `dvn fetch` takes the versions that are not here. There is no server: a shared drive or a folder that Dropbox or OneDrive copies is enough. Nothing in a remote is written a second time, and the record that names new versions comes last, so two people can push at once and a push that is cut off leaves a remote that still reads. Every chunk is compared with its ID before a commit names it. Each repository keeps its own line of commits: what arrives is added as commits that say who made them, when, and from which commit they come, and `dvn log` shows that. Two lines are never merged.
- **A bundle on the web.** `dvn import URL` takes a bundle from a web address, and `dvn checkout --lock --from FILE` or `--from URL` takes a bundle and then puts the files in place that `dvn.lock` names. A replication archive that hosts one file can so hold the data of a paper, and a reader who cloned the code gets it with one command. dvn uses a network nowhere else, and only to read.
- **Only what is new travels.** A chunk that the other side has is not sent again, and a version that is stored as its difference from an older one goes as that difference. `dvn bundle --since REV` leaves out what that version and the commits before it have. If the receiver lacks part of that, `import` takes nothing and ends with `incomplete-bundle`.
- **`git push` sends the data and `git pull` brings it.** In a repository with a remote, a new hook `pre-push` sends the commits of dvn to every remote before Git sends the lock, and the other hooks fetch what the lock names and no commit here holds, and then put the files in place. Run `dvn git on` once more in a clone that is connected already, to get the new hook. A remote that cannot be reached does not stop Git. `not-held` now names the next step: `dvn fetch`, or `dvn import` for a bundle.
- **Forgotten data stays forgotten.** `import` and `fetch` do not bring back content that `dvn forget` took out. `dvn forget --force --remote NAME PATH...` takes it out of a remote as well, which then refuses it from everybody.
- A bundle and a remote hold the data in full and are not encrypted.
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
