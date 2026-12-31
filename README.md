<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/logo-dark.svg">
  <img src="docs/images/logo-light.svg" alt="dvn" width="192">
</picture>

# Version control for data files

See changes row by row. Restore files byte for byte.

[![Latest release](https://img.shields.io/github/v/release/mgao6767/dvn.svg)](https://github.com/mgao6767/dvn/releases/latest)
[![Tests](https://github.com/mgao6767/dvn/actions/workflows/test.yml/badge.svg)](https://github.com/mgao6767/dvn/actions/workflows/test.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-78716c.svg)](LICENSE)

**[Install](#install)** · **[Try the demo](#quick-start)** · [Compare tools](#dvn-and-alternative-solutions) · [User guide](https://mgao6767.github.io/dvn/)

</div>

**dvn** is a command-line tool for versioning data files, including CSV, Excel, Stata, SAS, R and Parquet. Compare two files, trace a correction through history or recover the inputs to a published result. Work offline without a server or account, then [share changes](#sharing-a-repository) with your team.

<p align="center">
  <img src="docs/images/diff.svg" alt="dvn diff finds two corrected rates, a missing loan, a new loan and an added column in a 60,000-row CSV" width="892">
</p>

## Install

[Download the standalone executable](https://github.com/mgao6767/dvn/releases/latest) for Windows, macOS or Linux, or install it in a Python environment with pip.

```sh
pip install dvn
```

<details>
<summary><b>Homebrew, PowerShell, shell and source installs</b></summary>

**Homebrew** on macOS or Linux

```sh
brew install mgao6767/dvn/dvn
```

**Windows** (PowerShell)

```powershell
irm https://github.com/mgao6767/dvn/releases/latest/download/install.ps1 | iex
```

**macOS or Linux** (shell installer)

```sh
curl -LsSf https://github.com/mgao6767/dvn/releases/latest/download/install.sh | sh
```

**Build from source** with Rust 1.100 or later and a C compiler. This installs the current development version.

```sh
cargo install --locked --git https://github.com/mgao6767/dvn dvn-cli
```

Release binaries support Windows x86-64, macOS x86-64 and ARM64, and Linux x86-64 and ARM64 with glibc 2.28 or later. To verify a downloaded archive, use `gh attestation verify FILE --repo mgao6767/dvn`.

</details>

Run `dvn --version` to check the installation. [Installation guide and troubleshooting](https://mgao6767.github.io/dvn/start/install/)

## Quick start

**Two loan registers each contain eight loans. Why did the 2022 total fall by $410,000?**

Try it with a fictional dataset. The first command downloads two versions into a new folder called `dvn-demo`. The comparison runs locally.

```sh
dvn clone https://mgao6767.github.io/dvn/samples/loans.dvn dvn-demo
cd dvn-demo
dvn diff received friday --key loan
```

`received` and `friday` are tags naming the two versions. The `--key loan` option matches records by loan number, even if the rows move. Here are the three rows from the diff.

```text
  #  line  @@   loan  state  year  amount  rate         ltv
  1     5  ->   1004  NJ     2022  320000  49.8->4.98  0.80
  2     9  +++  1009  OH     2023  150000  6.90        0.90
  3     7  ---  1006  WA     2022  410000  4.85
```

**Loan 1006 was removed** (`---`). It accounted for the entire $410,000 difference. The new loan (`+++`) belongs to 2023, and the correction to loan 1004 (`->`) affected only its rate.

Trace loan 1006 through the history and export the original register without replacing the current file.

```sh
dvn log --key loan=1006 --columns amount -- loans.csv
dvn checkout received --output original.csv -- loans.csv
```

[Practice pulling a revision in a fresh clone](https://mgao6767.github.io/dvn/tutorials/pull-a-revision/) · [Try two Stata files](https://mgao6767.github.io/dvn/recipes/compare-two-stata-dta-files/) · [Start your first project](https://mgao6767.github.io/dvn/start/first-project/)

## Comparing data

Already have two files? Compare them in place without creating a repository. The older file goes first.

```sh
dvn diff --no-index original.csv loans.csv --key loan
```

Use `--key` with a unique identifier or a set of columns such as `--key firm,year`. By default, dvn compares rows in file order. Neither input is modified.

<details>
<summary><b>Inspect a large file or narrow a comparison</b></summary>

| Task | Command |
| --- | --- |
| Preview selected columns | `dvn show loans.csv --columns loan,year,amount` |
| Count changes without printing rows | `dvn diff received friday --key loan --limit 0` |
| Find missing records | `dvn diff received friday --key loan --only removed` |
| Review rate corrections | `dvn diff received friday --key loan --changed-in rate` |
| See the full values of one change | `dvn diff received friday --key loan --changes 1 --full` |

The examples use the [demo](#quick-start). For other datasets, you can [match renamed columns and set a numeric tolerance](docs/guide.md#rows-in-another-order-new-names-and-rounding).

</details>

## Start tracking your own files

For a standalone project, start in a separate folder containing `data/loans.csv`. Save the first version and tag it for later. If you want to connect an existing Git repository, [start with Git integration](#with-git) instead.

```sh
dvn init
dvn add data/loans.csv
dvn commit -m "Save the original loan register"
dvn tag submitted
```

Keep using your usual editor, spreadsheet or statistical software. After saving a revision, close the file and review the changes.

```sh
dvn diff
dvn add data/loans.csv
dvn diff --staged
dvn commit -m "Apply corrections from the lender"
```

In this workflow, `dvn add` stages the file as it exists at that moment. `dvn commit` records the staged version. Use `dvn diff HEAD` to include any edits made after staging.

### Commands

| Task | Command |
| --- | --- |
| Check staged, unstaged and untracked files | `dvn status` |
| See the history of one file | `dvn log -- data/loans.csv` |
| Compare your work with the submitted version | `dvn diff submitted` |
| Unstage a file and keep your edits | `dvn restore --staged data/loans.csv` |
| Try a different analysis on a branch | `dvn switch -c robustness` |
| Export the submitted data into a new folder | `dvn checkout submitted --into package` |
| Check repository integrity | `dvn fsck` |

Run `dvn COMMAND --help` for options or browse the [command reference](https://mgao6767.github.io/dvn/help/commands/).

## File formats

dvn stores **any file** and restores its exact bytes. For supported formats, `dvn show` and `dvn diff` also interpret the contents.

| Data | Formats | What you can inspect |
| --- | --- | --- |
| Tables | CSV, TSV, Parquet, Feather | Rows, columns and individual values |
| Statistical datasets | Stata, SAS, SAS transport, SPSS, R data frames (`.rds`) | Observations and variables |
| Spreadsheets | Excel (`.xlsx`, `.xlsm`, `.xlsb`, `.xls`) | One worksheet at a time with `--sheet` |
| Scientific arrays and images | NumPy, MATLAB, HDF5, NetCDF, FITS, NIfTI, MRC | Values at corresponding positions in an array |

Two files can hold the same table but differ in metadata or row order. The experimental [table ID](FORMAT.md#table-ids) helps check for that. See [format support and limitations](https://mgao6767.github.io/dvn/guide/stata-sas-r-python/).

## dvn and alternative solutions

**dvn shows changes row by row and restores files byte for byte.** Compare two survey releases, recover the exact Stata file behind a regression or build a replication package.

| Feature | <img src="docs/images/file-table.svg" width="22" alt=""> dvn | <img src="docs/images/pipeline.svg" width="22" alt=""> DVC <small>(Data Version Control)</small> | <img src="docs/images/database.svg" width="22" alt=""> Dolt |
|---|---|---|---|
| **Core Architecture** | Local-first CLI for versioning data files (Rust) | Data versioning and cloud sync alongside Git (Python) | Version-controlled SQL database (MySQL-compatible) |
| **What It Tracks** | Any file, including Stata, SAS, R, CSV, Parquet and Excel datasets | Large files and directories, including images, videos and model weights | Database tables, rows and schemas |
| **Diffing Granularity** | **Format-aware** diffs show changed rows, columns and values in supported files | **File-level** diffs list changed paths and optional hashes | **Cell-level** changes and schema diffs via SQL or the command line |
| **Storage Backend** | Local repository with optional remotes on a shared drive or server | Local cache and optional remotes (S3, GCS, Azure, SSH, Google Drive) | Database storage engine and optional remotes (DoltHub, DoltLab) |
| **Collaboration Model** | Push and pull via a shared folder, SSH or a dvn HTTPS server. Link to Git with `dvn.lock` | Share metadata through Git and sync data with `dvc push` and `dvc pull` | Multi-user SQL server, branches and merges, with pull requests on DoltHub |
| **Primary Use Case** | Academic research, econometrics and statistical scripts | Machine learning pipelines, MLOps and large unstructured datasets | Application backends, feature stores and collaborative data engineering |

[Compare use cases](https://mgao6767.github.io/dvn/guide/compare-tools/) for a research paper, a [DVC training pipeline](https://doc.dvc.org/start/data-pipelines/data-pipelines) and a [Dolt database](https://www.dolthub.com/docs/introduction/what-is-dolt/).

Already using [Git LFS](https://git-lfs.com/)? Use `dvn diff --no-index` on two local copies to inspect the records inside.

## With Git

Git tracks your code and `dvn.lock`, a small text file that lists paths and content IDs. dvn stores the data separately. A co-author can check their copy with `dvn status --lock` without downloading the full history.

<details>
<summary><b>Connect a Git project and verify its inputs</b></summary>

Check `git ls-files -- data` first. Git continues to track any files listed. [Review those paths](https://mgao6767.github.io/dvn/recipes/track-data-alongside-a-git-repository/) before continuing.

Run `dvn git on` once per clone to set up the repository and Git hooks. **With Git integration, `dvn add` registers paths.** A plain `dvn commit` reads all tracked data files from disk and stages the updated `dvn.lock` in Git. Review your data before committing.

```sh
dvn git on
dvn add data/loans.csv
dvn commit -m "Record inputs for the analysis"
git add .gitattributes .gitignore dvn.lock
git diff --cached --name-only
```

Review the staged paths. Once you have confirmed that the dataset is absent, stage any related code by name and commit.

```sh
git commit -m "Pin the data for the analysis"
dvn status --exit-code git:HEAD
```

The last command checks every file listed in the committed lock. When switching branches, Git hooks can restore data already available locally. If a hook warns, Git may still have switched branches. Check the inputs before running the analysis.

</details>

## Sharing a repository

- **Standalone projects** use `dvn push` and `dvn pull` with a [shared drive, SSH](https://mgao6767.github.io/dvn/guide/coauthors/) or [HTTPS server running dvn](website/src/content/docs/recipes/share-a-repository-over-https.md). Each collaborator works in a separate clone.
- **Git projects** use a [separate data remote](docs/git.md#sharing-the-data-of-a-git-commit). Run `dvn push` before `git push`. Collaborators run `dvn fetch` and `dvn checkout --lock` to get the data for their code.
- **Read-only access** works through a [static website or bucket served over HTTPS](https://mgao6767.github.io/dvn/recipes/publish-a-dataset-on-a-website/). Direct `s3://` remotes are planned.

## Reproducible analysis

### Citing a dataset

Make sure you track every input. Before running the analysis, use `dvn status --exact` to check for uncommitted changes. If the inputs match the current commit, record its full `data` ID from `dvn log -n 1 --json`. The ID depends only on the paths and exact bytes of the files. [Prepare a replication package](https://mgao6767.github.io/dvn/guide/papers/)

### Scripts and AI agents

Use `--json` for newline-delimited JSON. To check inputs against the committed Git lock, run `dvn status --exit-code git:HEAD`. Exit code `0` means every listed file matched, `1` means a file is missing or different, and a higher code means the check failed.

[JSON schema and exit codes](docs/interface.md) · [Stata, R and Python examples](https://mgao6767.github.io/dvn/guide/stata-sas-r-python/) · [Agent guide](https://mgao6767.github.io/dvn/ai/)

## Before you rely on it

> **Keep an independent backup.** Your local history lives in `.dvn` alongside your working files. Losing the disk can cost you both.

- Let other programs finish writing before you commit or restore. Keep live repositories out of folders synced by Dropbox, OneDrive or iCloud.
- **History is unencrypted.** A push can include deleted records, authors and messages. Check permissions first. To share a single snapshot, export it with `dvn checkout submitted --into package`.
- When Git ignores your datasets, commands that clean ignored files can delete unsaved work.
- After an interrupted checkout, dvn attempts recovery the next time you open the repository. If it stops, preserve the working files and journal and follow the [recovery guide](docs/guide.md#publication-and-recovery).
- Before 1.0, a minor release can introduce a new repository format or change the command interface. Check the [release notes](CHANGELOG.md) before upgrading a shared project.

[Backups and sensitive data](https://mgao6767.github.io/dvn/guide/keep-it-safe/) · [Troubleshooting](https://mgao6767.github.io/dvn/help/problems/) · [Known limitations](docs/guide.md#experimental-and-missing-parts)

## How it works

dvn splits files into chunks, identifies them by content and reuses unchanged chunks across versions. A restore checks the reconstructed bytes against their IDs. The format readers that explain a change never determine which bytes to save.

### Measurements

In a [reproducible benchmark](benchmarks/README.md#tables) on a Core i5-13600K with NVMe storage, a generated **79 MB CSV** with two million rows occupied **15.1 MB** in the repository. Inserting 100 rows added **0.03 MB**. Storage depends on the file format and edit. A small change to a compressed file can cost nearly a full copy.

<details>
<summary><b>The details</b></summary>

<br>

**Cutting.** The default chunker chooses boundaries from the file contents. After an insertion, it can find the same boundaries again further down the file and reuse the unchanged chunks.

**Naming.** Each chunk has a BLAKE3 content ID. A file manifest records the chunks in order. A data ID identifies the file paths and their contents, while a commit ID also covers the history and commit metadata.

**Storing.** dvn writes chunks to pack files. It can group values by column before compression or store differences against an earlier chunk. These transformations are reversible. Files that already use compression may offer little opportunity for reuse.

**Publishing.** A commit writes and syncs new data before atomically replacing `HEAD`. A checkout that replaces working files records its progress in a journal so that recovery can finish or roll back an interrupted operation.

**Reading back.** dvn reconstructs the chunks in order and checks their contents against the stored IDs. If verification fails, it reports an error. Run `dvn fsck` to check the repository.

**Using the whole computer.** dvn can read, hash and compress data in parallel. Changing the number of threads does not change the data ID.

**Comparing.** When comparing versions, dvn can skip matching chunks. For supported tables, it identifies added, removed and changed records. A unique key lets dvn match records even when their order changes.

</details>

## Documentation

[User guide](https://mgao6767.github.io/dvn/) · [CLI reference](docs/guide.md) · [Git integration](docs/git.md) · [Storage format](FORMAT.md) · [Transfer protocol](docs/protocol.md) · [Changelog](CHANGELOG.md)

## Contribute

Found a problem? [Open an issue](https://github.com/mgao6767/dvn/issues) with your dvn version, operating system and a small reproducible example using synthetic data. For bugs that could expose or destroy data, follow the [private reporting instructions](SECURITY.md).

We welcome patches and benchmark results. The [contributing guide](CONTRIBUTING.md) covers building and testing dvn.

## License

[MIT](LICENSE) © 2026 [Mingze Gao](https://mingze-gao.com)
