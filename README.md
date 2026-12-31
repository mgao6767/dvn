<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/mgao6767/dvn/main/docs/images/logo-dark.svg">
  <img src="https://raw.githubusercontent.com/mgao6767/dvn/main/docs/images/logo-light.svg" alt="dvn" width="292">
</picture>

### Data versioning

**Version control for datasets.** Keep every version of your data files. See which rows and columns changed.

[![Release](https://img.shields.io/github/v/release/mgao6767/dvn.svg)](https://github.com/mgao6767/dvn/releases/latest)
[![GitHub release downloads](https://img.shields.io/github/downloads/mgao6767/dvn/total.svg?label=GitHub%20downloads)](https://github.com/mgao6767/dvn/releases)
[![Monthly PyPI downloads](https://img.shields.io/pypi/dm/dvn.svg?label=PyPI%20downloads)](https://pypi.org/project/dvn/)

[![Tests](https://github.com/mgao6767/dvn/actions/workflows/test.yml/badge.svg)](https://github.com/mgao6767/dvn/actions/workflows/test.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-78716c.svg)](LICENSE)
[![Rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-d9480f.svg)](https://www.rust-lang.org)

[Website and guide](https://mgao6767.github.io/dvn/) · [Compare tools](#dvn-and-alternative-solutions) · [Install](#install) · [Quick start](#quick-start) · [Comparing data](#comparing-data) · [With Git](#with-git) · [Scripts and AI agents](#scripts-and-ai-agents) · [Commands](#commands) · [How it works](#how-it-works)

</div>

<p align="center">
  <img src="https://raw.githubusercontent.com/mgao6767/dvn/main/docs/images/diff.svg" alt="dvn diff lists two corrected rates, one removed row, one added row and a new column among 60,000 rows" width="900">
</p>

[Try two sample Stata files](https://mgao6767.github.io/dvn/recipes/compare-two-stata-dta-files/) or [follow the CSV walkthrough](https://mgao6767.github.io/dvn/start/first-project/). You can compare two files without starting a repository.

## Why dvn

> A table in your paper says 0.42. A year later the same code gives 0.39. The code is in Git, so you can show that it has not changed. The data is `loans_final_v3.csv`, and you can show nothing.

dvn gives a folder of data files a history and an ID that fixes every byte. Start locally with one program, no server and no account. When you want to collaborate, [push and pull](#sharing-a-repository) with a shared repository.

- **Readable changes.** dvn shows the rows and columns that changed in CSV, SAS, Stata, R, Parquet and Excel files.
- **Fast.** A CSV file of 79 MB with 2 million rows takes 0.1 seconds to commit for the first time. Comparing two versions of it takes 0.3 seconds or less.
- **Small.** dvn stores each distinct chunk once. That file takes 15 MB to store. Adding 100 rows takes another 0.03 MB.
- **Careful.** Every byte that is read from the history is checked against its BLAKE3 hash. An interrupted commit leaves the old version or the new one, never half of each.
- **Works with Git.** A small text file ties each Git commit to its data. Switch the branch, and the data follows.
- **Made for scripts too.** Every command takes `--json`, and errors name the next step.

### dvn and alternative solutions

**dvn shows changes row by row and restores files byte for byte.** Compare two survey releases, recover the exact Stata file behind a regression or build a replication package.

| Feature | <img src="docs/images/file-table.svg" width="22" alt=""> dvn | <img src="docs/images/pipeline.svg" width="22" alt=""> DVC <small>(Data Version Control)</small> | <img src="docs/images/database.svg" width="22" alt=""> Dolt |
|---|---|---|---|
| **Core Architecture** | Local-first CLI for versioning data files (Rust) | Data versioning and cloud sync alongside Git (Python) | Version-controlled SQL database (MySQL-compatible) |
| **What It Tracks** | Any file, including Stata, SAS, R, CSV, Parquet and Excel datasets | Large files and directories, including images, videos and model weights | Database tables, rows and schemas |
| **Diffing Granularity** | **Format-aware** diffs show changed rows, columns and values in supported files | **File-level** diffs list changed paths and optional hashes | **Cell-level** changes and schema diffs via SQL or the command line |
| **Storage Backend** | Local repository with optional remotes on a shared drive or server | Local cache and optional remotes (S3, GCS, Azure, SSH, Google Drive) | Database storage engine and optional remotes (DoltHub, DoltLab) |
| **Collaboration Model** | Push and pull via a shared folder, SSH or a dvn HTTPS server. Link to Git with `dvn.lock` | Share metadata through Git and sync data with `dvc push` and `dvc pull` | Multi-user SQL server, branches and merges, with pull requests on DoltHub |
| **Primary Use Case** | Academic research, econometrics and statistical scripts | Machine learning pipelines, MLOps and large unstructured datasets | Application backends, feature stores and collaborative data engineering |

For a model training run, [DVC](https://doc.dvc.org/start/data-pipelines/data-pipelines) connects the training data, code and model weights. For an application database, [Dolt](https://www.dolthub.com/docs/introduction/what-is-dolt/) lets you review changes to SQL tables before merging them. [Compare use cases](https://mgao6767.github.io/dvn/guide/compare-tools/).

Already using [Git LFS](https://git-lfs.com/)? Keep storing large files through Git LFS and use `dvn diff --no-index` on two copies to inspect the values inside.

### Beside Delta Lake, Iceberg and lakeFS

Table formats of data lakes give versions to tables that are written through their engine, on object storage, by pipelines. dvn gives versions to the files that a researcher already has, in the folder of the project, beside the code.

| | Delta Lake, Iceberg, Hudi, lakeFS | dvn |
|---|---|---|
| What has versions | Tables written through Spark, Trino or a catalogue | Files as they are: Stata, SAS, SPSS, R, Excel, CSV, Parquet |
| What it needs | Object storage and a cluster or a service | One program, no server and no account |
| Who writes the data | Pipelines | Stata, SAS, R, Python or Excel, by saving a file |
| A version gives back | The rows of the table | The same file, byte for byte |
| Tied to the code | In another system | By a lock in the Git repository |

For petabytes, many writers at once or queries on an old state in SQL, a data lake is the right tool, and dvn does not try to be one.

## Install

dvn was called rdv up to 0.3.0. The [change log](CHANGELOG.md) says how to move a project of rdv over, in four steps.

**Windows**, in PowerShell:

```powershell
irm https://github.com/mgao6767/dvn/releases/latest/download/install.ps1 | iex
```

**Linux and macOS:**

```sh
curl -LsSf https://github.com/mgao6767/dvn/releases/latest/download/install.sh | sh
```

Run the same line again to update.

**With Homebrew**, on macOS or Linux:

```sh
brew install mgao6767/dvn/dvn
```

**With pip**, into a Python environment, where it adds the command `dvn`:

```sh
pip install dvn
```

You can also take the program from the [latest release](https://github.com/mgao6767/dvn/releases/latest) and put it anywhere: it is a single file. Each release also has a winget manifest. Packages exist for Windows on x86-64, and for Linux (glibc 2.28 or later) and macOS on x86-64 and ARM.

From 0.4.0 on, every file of a release is signed by the GitHub workflow that built it. With the [GitHub CLI](https://cli.github.com), `gh attestation verify FILE --repo mgao6767/dvn` checks a downloaded file against the source it was built from.

To build it yourself, you need stable Rust 1.100 or later and a C compiler:

```sh
cargo install --locked --git https://github.com/mgao6767/dvn dvn-cli
```

## Quick start

Start a repository, and commit the data as you received it:

```console
$ dvn init
$ dvn add data/loans.csv
staged 1 file; 180,214 bytes stored
  added  data/loans.csv
$ dvn commit -m "Raw extract"
committed fd2f812a1b7e  1 added, 0 modified, 0 removed; 0 bytes stored  on main
```

A script, a colleague or an AI agent changes the file. See what happened, and keep it:

```console
$ dvn status
on main
not staged: 1 file
  modified  data/loans.csv
  To commit them: dvn add PATH and then dvn commit, or dvn commit -a
$ dvn diff                      # the picture at the top of this page
$ dvn commit -a -m "Correct rates, add loan-to-value"
committed 425d6edde409  0 added, 1 modified, 0 removed; 34,767 bytes stored  on main
```

The file is 1.9 MB long. The new column, the two corrected rates and the other edits took 35 KB.

As in Git, `dvn add` stages what a file holds, and `dvn commit` records what is staged. `dvn commit -a` takes every tracked file as it is now, including removals. A new file needs `dvn add` first. To choose what goes into a commit:

```sh
dvn add data/loans.csv            # stage this file as it is now
dvn status                        # staged, not staged, and files that are not tracked
dvn diff --staged                 # what the next commit changes
dvn commit -m "Correct rates"
```

To change your mind before committing, `dvn restore --staged data/loans.csv` takes the file out of the next commit and leaves it on disk. Run `dvn add` again when you want to include it.

A file `.dvnignore`, with the syntax of `.gitignore`, names what `status` and `add .` pass over.

To inspect an earlier version, export it to a new file. Choose the commit ID from `dvn log -- data/loans.csv`. Here `HEAD~1` works because the last project commit changed the loans.

```sh
dvn checkout HEAD~1 --output raw.csv -- data/loans.csv
```

To put the earlier file back in place and stage it, use `dvn checkout HEAD~1 -- data/loans.csv`. To undo the entire last commit in a new commit, use `dvn revert HEAD` from a clean working tree.

`checkout` does not overwrite changes that you have not committed. It stops and says what you can do:

```console
$ dvn checkout HEAD~1 -- .
error[pending-changes]: data/loans.csv has changes that are not committed
  keep them:    dvn commit -a -m "..."
  destroy them: dvn checkout --force HEAD~1 -- data/loans.csv
```

Try something on a branch, as in Git, and go back to `main` when you like. Each branch has its own commits, and `switch` puts its files in place:

```sh
dvn switch -c winsorised          # a new branch, starting here
# Edit data/loans.csv and save it, then run
dvn add data/loans.csv
dvn commit -m "Winsorise at 1%"   # goes to the branch
dvn switch main                   # the files of main are back
dvn branch                        # list the branches
dvn log main..winsorised          # what the branch has and main does not
dvn merge winsorised              # bring its commits into main
dvn log --graph --oneline         # see how the commits fit together
```

A merge takes each file from the side that changed it. If both sides changed the same file, dvn writes nothing into it: the file stays as it is here, `dvn status` lists it as unmerged, and `dvn diff --theirs` shows the rows that the other side has differently. Make the file what it should be, or take a side whole with `dvn restore --theirs PATH`, then `dvn add PATH` and `dvn merge --continue`. `dvn merge --abort` goes back.

These commands are independent examples. Choose the one you need.

```sh
dvn commit --amend -m "Winsorise at 1%, both tails"   # replace the last commit
dvn stash                         # put aside what is not committed
dvn stash pop                     # and bring it back
dvn cherry-pick 3f9c2ab1          # apply what one commit changed, here
dvn rebase main                   # put the commits of this branch after main
dvn rebase -i main                # the same, and say for each commit what to do with it
dvn reflog                        # where HEAD was, the newest first
dvn branch rescue "HEAD@{1}"      # keep the previous position without replacing files
```

## Comparing data

**Any two files.** This needs no repository:

```sh
dvn diff --no-index loans_v1.csv loans_v2.csv
```

**Any two versions:**

```sh
dvn diff                                       # the files on the disk with what is staged, or else the last commit
dvn diff HEAD~3 HEAD                           # two commits
dvn diff HEAD~3:prices.csv HEAD:prices_v2.csv  # two files in the history
```

New variables, filtered rows and dropped years are counted as what they are, also when they come together. The marks follow the [Tabular Diff Format](https://specs.frictionlessdata.io/tabular-diff): `+++` added, `---` removed, `->` changed.

**A part of a long answer.** Every change has a number, so you can go through millions of them in steps or look for one kind:

| Question | Command |
|---|---|
| How much changed, and in which columns? | `dvn diff --limit 0` |
| What comes next? | `dvn diff --changes 101:200` |
| Which rows are gone? | `dvn diff --only removed` |
| Where did the rate change? | `dvn diff --changed-in rate --columns loan,rate` |
| What exactly is change 257? | `dvn diff --changes 257 --full` |

**Looking into a file** works for the same formats, on the disk or in the history:

<p align="center">
  <img src="https://raw.githubusercontent.com/mgao6767/dvn/main/docs/images/show.svg" alt="dvn show prints the columns and the first rows of a Stata file" width="900">
</p>

```sh
dvn show HEAD~3:loans.dta --rows 501:520 --columns loan,rate
```

**The same table in another file.** A file that was sorted, saved again or converted is another file, but it may hold the same table. `--table-id` gives an ID of the column names and the values alone:

```console
$ dvn show loans.dta --table-id
loans.dta  stata  4 rows, 4 columns, 3,207 bytes
  columns: loan (number), firm (text), rate (number), year (number)
  table ID: t1:54bf7d41a4aba0dfee652525e5085ae8a956cc0022088d4ecf41da9252683062
$ dvn show loans_sorted.parquet --table-id
loans_sorted.parquet  parquet  4 rows, 4 columns, 2,767 bytes
  columns: firm (text), loan (number), year (number), rate (number)
  table ID: t1:54bf7d41a4aba0dfee652525e5085ae8a956cc0022088d4ecf41da9252683062
```

The same ID means the same columns with the same values in the same rows, in any order of rows and columns and in any format. dvn errs to one side only: tables with one ID are the same, while the same data can get two IDs where a format writes a value another way, as a CSV file does with `6.0` for the number 6. The ID is experimental, and [FORMAT.md](FORMAT.md#table-ids) defines it.

**What belongs together.** Rows are paired in the order of the files, a renamed column counts as one removed and one added, and values are compared exactly. dvn does not guess, but you can tell it more:

| The files differ in this way | Option |
|---|---|
| Rows are in another order | `--key loan,year` pairs them by the values in these columns |
| An identifier is `007` in one file and `7` in the other | `--key loan --key-numbers` reads the key as numbers |
| A column has another name now | `--rename rate int_rate` |
| Numbers were rounded or computed again | `--tolerance 0.001` takes numbers this close for equal, and gives the largest difference in each column |

If a key does not tell all rows apart, dvn says so and names two rows with the same one. Column names can hold anything. In a list, one with a comma goes between double quotes: `--columns 'loan,"rate, adjusted"'`. The number of the column works too: `--columns 1,4`.

## Sharing a repository

Without Git around the data, dvn itself takes commits from one repository to another, with the commands of Git. A remote is a repository in a folder that your computer reaches: on a network drive, an external disk or the same disk.

```console
$ dvn init --bare /mnt/group/loans.dvn        # once: a repository without working files, on the group's drive
$ dvn clone /mnt/group/loans.dvn loans        # one copy per person
$ cd loans
# For an empty repository, one person puts loans.csv here and runs
$ dvn add loans.csv
$ dvn commit -m "First version"
$ dvn push                                    # send your commits
$ dvn pull                                    # fast-forward to the shared branch
```

`dvn push` moves the branch there only forward. If a coauthor pushed first, run `dvn fetch` and review `dvn log --graph --oneline HEAD...origin/main`. When both of you have new commits, `dvn pull` stops after fetching. Choose `dvn merge origin/main` to keep both lines of history or `dvn pull --rebase` to replay your local commits. A file that both of you changed is [unmerged](docs/guide.md#commands) and stays as you have it until you say what it should be. `dvn status` says whether your branch is ahead of the shared one or behind it.

Every chunk is checked against its ID when it arrives. If a push loses its connection, the remote may already have accepted the update. Run `dvn fetch` and `dvn status` before retrying. Use a local disk or a network drive for the shared repository. Avoid folders that Dropbox, OneDrive or a similar service syncs.

The shared repository can also be on another machine that you reach with `ssh`. Name it as Git does:

```console
$ ssh ann@server.example.org dvn init --bare data/loans.dvn    # once, on the server
$ dvn clone ann@server.example.org:data/loans.dvn loans        # or ssh://ann@server.example.org/~/data/loans.dvn
$ cd loans
$ dvn push
```

That machine needs dvn and your account, and nothing else: for the length of one command, `ssh` starts a second dvn there and the two talk, so no service runs and no port is opened. As with Git, a fetch starts `dvn upload-pack` there, which only reads, and a push starts `dvn receive-pack`, so the server can give a key that may fetch and not push. Everything else is the same as between two folders. If the program there is not on the path, `DVN_REMOTE_DVN` names it. `DVN_SSH_COMMAND` gives the `ssh` command with its options, such as `ssh -i KEYFILE`, as `GIT_SSH_COMMAND` does for Git, and `DVN_SSH` names another program alone. [docs/protocol.md](docs/protocol.md) describes what the two sides say to each other.

A group without `ssh` accounts on one machine can push over HTTPS instead, as with Git's smart HTTP. A web server that the group already has, Apache or nginx, checks the logins and starts `dvn http-backend` for each request:

```console
$ dvn clone https://data.example.org/dvn/loans.dvn loans
$ cd loans
$ dvn push                                                 # asks Git for the login when the server wants one
```

`dvn http-backend` is a CGI program like `git http-backend`: it answers one request and ends, so no service of dvn runs and dvn opens no port. Everybody who reaches it may fetch, and it takes a push only from a login that the web server has checked. dvn has no passwords of its own: when the server answers 401, it asks `git credential` for the login, which is what Git itself does, and sends it over `https` only. [The recipe](website/src/content/docs/recipes/share-a-repository-over-https.md) has the lines for nginx and for Apache.

To publish a dataset with its history, put a repository where a web server gives out files: a folder of a university web space, a static host or a bucket with a web address. Anyone then clones it and later fetches what is new, and nobody can push there:

```console
$ dvn clone --bare . ../loans.dvn                          # the folder to upload, once
$ rsync -a ../loans.dvn/ ann@www.example.org:public_html/loans.dvn/
$ dvn clone https://www.example.org/~ann/loans.dvn         # everybody else
```

Static hosting is read-only. dvn requests the repository files and pack ranges it needs and checks every record against its ID. To publish a newer version, `dvn push` to the folder and upload it again. A bucket served over HTTPS works this way today. Direct `s3://` remotes are planned for a future release.

## With Git

Git keeps the code, dvn keeps the data, and `dvn.lock` ties them together. It is a small text file in Git that names every data file by its content. Check `git ls-files -- data` first. Any files it lists are already tracked by Git. Stage code separately by name and check the list before committing.

```sh
dvn git on                       # once in each clone. It starts dvn there if needed
dvn add data                     # dvn keeps these files, and Git leaves them out
dvn commit -m "Add 2024"         # stores the data, writes dvn.lock and stages it for Git
git add .gitattributes .gitignore dvn.lock
git diff --cached --name-only    # check the list before committing
git commit -m "Add 2024"         # the code and the lock
```

From then on the data follows the branch, also after `git reset --hard`, `git stash`, `git cherry-pick` and `git revert`. `git diff` shows rows and columns:

<p align="center">
  <img src="https://raw.githubusercontent.com/mgao6767/dvn/main/docs/images/git.svg" alt="git switch brings the data of the branch, and git diff main shows the three rows that are missing in it" width="900">
</p>

`git:REV` stands for the data of a Git commit, branch or tag wherever dvn takes a revision:

```sh
dvn diff git:v1-submitted git:v2-submitted     # what changed between two submissions
dvn checkout git:v1-submitted --output old.csv -- data/loans.csv
dvn checkout git:v1-submitted --into package   # all data of that tag in a folder, for a replication package
dvn status --lock                              # is this the data that the code was committed with?
```

The last command works even without a dvn repository. A colleague can check their own copy of the data, or [get the exact files from a separate data remote](docs/git.md#sharing-the-data-of-a-git-commit). With that remote configured, `dvn push` shares the current Git branch's data history, including earlier versions and commit messages. In another clone, `dvn fetch` brings the history and `dvn checkout --lock` restores the files for the checked-out code. Your co-author can now run `dvn log --key loan=1004 --columns rate -- loans.csv` to see when a rate changed.

**A file that was only saved again.** Stata writes the time into every file, and a sort changes every byte, so a file can differ from the lock and still hold the same data. `dvn git on --table-ids` lets the lock keep the [table ID](#comparing-data) of each file, for everybody who has the lock:

```console
$ dvn status --lock
different: 1 of 2 files
  data of the lock: 410ab66c1a99317904a1a22cd2c0611141c3e40b795933ed7542c1c78581d152
  changed  data/loans.dta  (the same table: other bytes, the same columns and values)
```

This is experimental. A commit then reads each new table once more, which takes about a second for a million rows, and dvn 0.4.0 does not read such a lock. `dvn git on --no-table-ids` takes the IDs out again.

- A file is replaced only if a commit of dvn holds its content. If one file has other changes, nothing is touched, and dvn names the file.
- `git clean -x` deletes the data files, because Git ignores them. The history in `.dvn` stays, so `dvn checkout --lock` can restore the files in the current lock if dvn holds them. Only `git clean -ff`, with the force given twice, deletes the history too.

- `dvn forget` says which branches and tags of Git still name a version before it takes that version out.

[dvn and Git](docs/git.md) covers merging, conflicts, what the hooks do and what others can see.

**Without Git,** a tag names a version: `dvn tag submitted`, and later `dvn diff submitted`.

## Citing a dataset

Every commit has a data ID. It follows from the names and the contents of the files and from nothing else, so the same data has the same ID on every computer, whoever committed it and when.

```text
$ dvn log
commit 4be0a9d27c11  2026-03-02T10:15:00Z  0 added, 1 modified, 0 removed  on: HEAD, main
  author: Ada Lovelace <ada@example.org>  data: 7c1d0e94a2f3
    Add 2024
```

`dvn log --json` and `dvn status --lock` give it in full. Put it in the paper, and ship `dvn.lock` with the replication package. The lock is written in a project that uses Git, by `dvn git on`. A reader then runs `dvn status --lock` in the folder with the data, which needs no repository and no Git: `same` and that ID mean they hold exactly the cited data. For you, `data:7c1d0e94` is a revision like any other: `dvn checkout data:7c1d0e94 --into package`.

**Which ID is which.** dvn works with the first three. The table ID is an extra, and it replaces none of them.

| ID | What it names | It changes when | Where you see it |
|---|---|---|---|
| Commit ID | One saved version, with its message, time and author | Anything about the commit differs | `dvn log` |
| Data ID | The files of a version alone: their names and exact bytes | A file is added, removed, renamed or changed in any byte | `dvn log`, `dvn status --lock` |
| File ID | One file's exact bytes | Any byte changes, also when a program only saved the file again | `dvn.lock`, `dvn diff --json` |
| Table ID | The column names and values of one table | A name or a value changes. Not when rows are sorted or the format changes | `dvn show --table-id` |

Cite the data ID: it proves the exact files. The table ID answers another question, whether a file that is no longer the same file still holds the same table. It is experimental and off in the lock unless you ask for it.

## Scripts and AI agents

Before running an analysis, check the inputs against the lock committed with the code. The second command runs only if every file matches byte for byte.

```sh
dvn status --exit-code git:HEAD && python analysis.py
```

After a script writes the file, run the same two commands every time.

```sh
dvn add data/loans.dta
dvn commit -m "Update loans"
```

`add` stages the current file, even on the first run. `commit` saves what is staged. If nothing changed, dvn makes no new version. See the [Stata, R and Python examples](https://mgao6767.github.io/dvn/guide/stata-sas-r-python/#save-a-version-at-the-end-of-a-script).

With `--json`, every command writes one object to a line and ends with one of the type `end`:

```console
$ dvn diff --changed-in rate --columns loan,rate --json
{"type":"file","path":"data/loans.csv","change":"modified", ... ,"added":0,"removed":0,"changed":1, ... }
{"type":"row","n":1,"change":"changed","old_line":5,"new_line":5,"differs":[1],"old":["100001","4.98"],"new":["100001","9.99"]}
{"type":"end","schema":2,"files":1,"compared":1,"different":true,"complete":true}
```

- Counts are exact, and an answer says what it left out and which option shows it.
- The same question gives the same answer, for any number of threads and any memory limit.
- Errors have a name, such as `pending-changes`, and an exit code: 1 differences (with `--exit-code`), 2 wrong usage, 3 conflict, 4 damaged data, 5 input, output or unsupported.
- There is no pager, and no prompt except `stash -p`, `rebase -i` and a login for a web server.

[The interface](docs/interface.md) lists all fields and says what stays stable. Rust programs can use the `dvn-core` library.

## File formats

Every file can be stored and restored exactly. For these formats dvn also knows the table:

| Format | Rows and columns in `diff` and `show` | Stored by column, so new versions stay small |
|---|---|---|
| CSV and other delimited text | Yes | Yes |
| SAS `sas7bdat` | Yes | If written without compression |
| SAS transport `xpt` | Yes, for versions 5 and 8 with one table in the file | Yes |
| Stata `dta` | Yes | Versions 102 to 119: every Stata |
| R `rds` | Yes, for data frames, except lists inside columns | If saved with `compress = FALSE` |
| SPSS `sav` and `zsav` | Yes | No, its rows are packed already |
| Feather (Arrow files) | Yes, except lists inside columns | No |
| Parquet | Yes, except lists inside columns | No, its bytes are packed already |
| Excel `xlsx`, `xlsm`, `xlsb` and `xls` | Yes, one sheet at a time: `--sheet NAME` | No, its bytes are packed already |

Each new version of a Parquet file, an Excel workbook, a compressed SAS or R file or a zip usually costs about as much as a full copy. [Some settings help](docs/guide.md#tables).

## Measurements

A generated table of loan payments, 2 million rows and 79 MB as CSV, on a Core i5-13600K:

| New version | Added to the repository | Commit | `diff` |
|---|---:|---:|---:|
| First version | 15.1 MB | 0.11 s | |
| 100 rows inserted at random places | 0.03 MB | 0.12 s | 0.05 s |
| 30% of the rows removed | 2.6 MB | 0.27 s | 0.20 s |
| Columns in reverse order | 1.4 MB | 0.29 s | 0.20 s |
| A column of random numbers added | 6.7 MB | 0.37 s | 0.22 s |
| One column recomputed in every row | 6.3 MB | 0.34 s | 0.28 s |

[All measurements](benchmarks/README.md), with the commands that repeat them.

## Before you rely on it

> [!IMPORTANT]
> dvn is young. Keep a separate backup of data that you cannot replace. A repository on the same disk does not protect against losing the disk.

- Branches, merges, rebase, stash and remotes are new, and remotes over HTTPS are the newest part. They are tested like the rest, and less used.
- A history keeps everything. For data that must be destroyed, `dvn forget` takes old versions out for good. It cannot wipe the drive or your backups.
- Close programs that write to your files before a commit or checkout.
- Not tested in folders that Dropbox, OneDrive, iCloud Drive or a similar service copies to other computers, and `init` warns there. Such a service copies the history file by file. Use the project from one computer at a time, let the copying finish in between, and run `dvn fsck` after it.
- Not for source code, backups, or files that change completely each time, such as compressed archives and video.
- Planned: `diff` for columns of a fixed width and for lists inside Parquet columns.

## Commands

| Command | What it does |
|---|---|
| `dvn init [DIR]` | Start a repository in this folder, or in DIR. `--bare` makes one without working files, for others to push to |
| `dvn clone [-b BRANCH] PATH [DIR]` | Make a repository from another one, with its commits and files, on its branch or on the one you name. `HOST:PATH` or `ssh://HOST/PATH` is one on another machine, and `https://HOST/PATH` one behind a web server |
| `dvn fetch`, `dvn pull`, `dvn push` | Fetch commits, fetch and fast-forward, or send yours. `push -u REMOTE BRANCH` the first time, `push --all` for every branch, and `pull --rebase` to put your commits after theirs without a merge |
| `dvn remote [-v]` | List the other repositories that this one knows. `add NAME PATH`, `remove`, `rename`, `set-url`, `get-url` |
| `dvn config user.name NAME` | Say who makes the commits here, also `user.email`. `--list` shows every setting |
| `dvn add PATH...` | Stage what files hold, or all files in a folder, for the next commit. `-A` every file, `-u` only tracked ones |
| `dvn rm PATH...` | Delete files and stage that. With `--cached` the files stay and are no longer tracked |
| `dvn status` | Show the branch and what is staged, not staged and not tracked. `-s` for one line each, `-sb` with the branch first, `--exact` reads every file to be sure |
| `dvn commit -m MESSAGE` | Record what is staged. `-a` takes every tracked file as it is now, and `PATH...` only some |
| `dvn restore --staged PATH...` | Take files out of the next commit. The working files stay |
| `dvn reset [--soft\|--mixed\|--hard] [REV]` | Move the branch to a commit, with the index and the working files as far as the option says |
| `dvn log [REV] [-- PATH...]` | List the commits, those that lead to a branch or a commit, or those that changed a file. `--oneline` for one line each |
| `dvn show REV` | Show a commit and the rows and columns that it changed |
| `dvn show FILE` | Show the columns and some rows, also of `REV:PATH`. With `--table-id`, the ID of its table |
| `dvn diff [REV [REV]]` | Show the rows and columns that changed and are not staged, or between commits. `--staged` for what the next commit changes |
| `dvn diff --no-index OLD NEW` | Compare any two files |
| `dvn symbolic-ref --short HEAD` | Print the current branch. On no branch it fails |
| `dvn branch [NAME [REV]]` | List the branches, or make one. `-d` deletes, `-m` renames, and `-u REMOTE/BRANCH` says which branch of a remote it follows |
| `dvn switch NAME` | Go to a branch and put its files in place. `-c NAME` makes it first, and `-` is the branch you were on before |
| `dvn merge NAME` | Bring the commits of another branch into this one. `--continue` ends a merge whose files are settled, `--abort` undoes it |
| `dvn diff --theirs`, `--ours`, `--base` | In a merge, compare the unmerged files with one side |
| `dvn restore --theirs PATH...`, `--ours` | In a merge, make an unmerged file what one side has |
| `dvn checkout NAME`, `dvn checkout REV` | Go to a branch, or to a commit on no branch, as in Git |
| `dvn checkout REV -- PATH...` | Put earlier versions of files back in place and stage them. `HEAD` stays where it is |
| `dvn restore [--source REV] PATH...` | Make working files what is staged, or what a commit has, whatever they hold now |
| `dvn checkout REV --output DEST -- PATH` | Export an earlier version to a new file |
| `dvn checkout REV --into FOLDER` | Export all files of a version into a folder, or the PATHs after `--` |
| `dvn revert COMMIT` | Undo what a commit changed, with a new commit |
| `dvn commit --amend` | Replace the last commit, with what is staged and with the message after `-m` if there is one |
| `dvn cherry-pick COMMIT...` | Apply what commits changed, each as a new commit here. `A..B` is a range |
| `dvn rebase [-i] [--onto NEW] [UPSTREAM]` | Put the commits of this branch after another commit. With `-i` a list opens in your editor: `pick`, `reword`, `edit`, `squash`, `fixup` or `drop` for each commit, in the order you give them |
| `dvn cherry-pick --continue`, `--skip`, `--abort` | Go on after a file that both sides changed is settled, pass over the commit, or go back. The same for `rebase` |
| `dvn stash`, `dvn stash pop` | Put aside what is not committed, and bring it back. `dvn stash push PATH...` takes only those files, and `-p` asks for each file. Also `list`, `show`, `apply`, `drop`, `clear`, `branch` |
| `dvn reflog [BRANCH]` | List where `HEAD` was, or a branch. `HEAD@{N}` and `main@{N}` name the commit of an entry |
| `dvn tag NAME [REV]` | Name a commit. `-d` deletes the name |
| `dvn git on`, `dvn git off` | Connect with the Git repository around the data, or stop that |
| `dvn status --lock` | Compare the files with `dvn.lock`. Use `dvn status --exit-code git:HEAD` to check against the committed lock in a script |
| `dvn log --key loan=2 --columns rate -- loans.csv` | Show when the rate of this loan changed |
| `dvn checkout --lock` | Bring the data that `dvn.lock` names |
| `dvn fsck` | Check every stored byte |
| `dvn recover` | Finish or undo an interrupted checkout. The next command does this by itself |
| `dvn gc --dry-run` | Preview what `dvn gc` can reclaim, including commits that lose their last reflog entry |
| `dvn update-server-info` | Write the list of tags that a web server needs. dvn does this by itself |
| `dvn forget PATH...` | Preview old content that can be removed. Check all affected paths before using `--force` |

A revision is `HEAD`, a branch, `REMOTE/BRANCH`, a tag, the first 8 or more digits of a commit ID, `git:REV`, or `data:ID`. `~N` after it goes N commits back, and `^2` to the second parent of a merge. `HEAD@{N}` and `BRANCH@{N}` are where it was N moves ago, and `stash@{N}` is an entry of the stash. `--threads`, `--memory` and `--drive` limit what dvn uses. `dvn COMMAND --help` explains each command, and the [guide](docs/guide.md) covers options, limits and recovery.

## How it works

dvn cuts each file into pieces, stores every different piece once, and remembers which pieces make up which version.

```mermaid
flowchart LR
    B["Commit 2"] --> A["Commit 1"]
    A --> P1["Piece 1"] & P2["Piece 2"] & P3["Piece 3"]
    B --> P1 & N["Piece 2, changed"] & P3
```

<details>
<summary><b>The details</b></summary>

<br>

**Cutting.** Pieces are 64 KiB to 1 MiB long. dvn cuts where the last few bytes match a pattern, not at fixed positions. If you insert a row, the cuts after it move along with the data, so only the piece around the row is new.

**Naming.** Each piece is named by the BLAKE3 hash of its contents. Two pieces with the same name are the same data, so dvn stores it once, no matter which file or version it came from. Lists of pieces, lists of files and commits are named in the same way. The name of a commit therefore covers every byte in it.

**Storing.** A new piece is compressed with [Zstandard](https://facebook.github.io/zstd/). In a table, the values of each column are put next to each other first, because they resemble each other. If a piece only changed in part, dvn stores what is new in it, provided the same rows are near where they were in the last version. New pieces are appended to large pack files, which is faster than writing thousands of small ones.

**Publishing.** A commit writes and syncs all new data first. Its last step replaces one small file, `HEAD`, which points to the current state. If dvn stops before that step, the old state still counts. If it stops after, the new one does. A checkout that replaces several files keeps a journal, so the next command can undo or finish it.

**Reading back.** To restore a version, dvn looks up its pieces, unpacks them, checks each against its name and writes them in order. A damaged piece gives an error, never wrong data.

**Using the whole computer.** Many threads read, hash and compress at the same time, within the limit of `--memory`. The names of pieces and commits never depend on the number of threads.

**Comparing.** `dvn diff` reads only the pieces that differ. It pairs equal rows first, then rows that agree in the columns that stayed the same. If a long block came or went, it searches both versions for the place where they meet again.

</details>

## Learn more

[Website](https://mgao6767.github.io/dvn/) · [Guide](docs/guide.md) · [Interface](docs/interface.md) · [Measurements](benchmarks/README.md) · [Repository formats](FORMAT.md) · [Protocol](docs/protocol.md) · [Changes](CHANGELOG.md)

## Contribute

Bug reports, measurements from other machines and patches are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md). Please report anything that could lose or expose data as described in [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE) © 2026 [Mingze Gao](https://mingze-gao.com), author of [frds](https://frds.io)
