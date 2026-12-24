<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/logo-dark.svg">
  <img src="docs/images/logo-light.svg" alt="rdv" width="280">
</picture>

### Research Data Version

**Version control for datasets.** Keep every version of your data files. See which rows and columns changed.

[![Tests](https://github.com/mgao6767/rdv/actions/workflows/test.yml/badge.svg)](https://github.com/mgao6767/rdv/actions/workflows/test.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-78716c.svg)](LICENSE)
[![Rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-d9480f.svg)](https://www.rust-lang.org)

[Install](#install) · [Quick start](#quick-start) · [Commands](#commands) · [How it works](#how-it-works) · [Guide](docs/guide.md)

</div>

<p align="center">
  <img src="docs/images/diff.svg" alt="rdv diff lists one changed, one removed and one added row, a new column and a removed column" width="900">
</p>

## Why rdv

> A table in your paper says 0.42. A year later the same code gives 0.39. The code is in Git, so you can show that it has not changed. The data is `loans_final_v3.csv`, and you can show nothing.

rdv gives a folder of data files what Git gives source code: a history, and an ID that fixes every byte. It works on ordinary files on your own disk.

- 🔍 **Readable changes.** Rows and columns that changed in CSV, SAS, Stata and Parquet files, not a wall of bytes.
- ⚡ **Fast.** A CSV file of 79 MB with 2 million rows takes 0.1 seconds to commit. Comparing two versions of it takes 0.1 to 0.5 seconds. [Measurements](benchmarks/README.md)
- 📦 **Small.** That file takes 15 MB to store. 100 inserted rows add 0.03 MB, and all columns in another order add 1.4 MB.
- 🔒 **Careful.** Every byte that is read is checked against its BLAKE3 hash. A commit that is interrupted leaves the old version or the new one, never half of each.
- 🤖 **Ready for scripts and AI agents.** `--json` everywhere, errors that name the next step, and [an interface that stays the same](docs/interface.md).
- 🪶 **Simple.** One program. No server, account or configuration.

## Install

**Windows**, in PowerShell:

```powershell
irm https://github.com/mgao6767/rdv/releases/latest/download/install.ps1 | iex
```

**Linux and macOS:**

```sh
curl -LsSf https://github.com/mgao6767/rdv/releases/latest/download/install.sh | sh
```

Run the same line again to update. You can also take the program from the [latest release](https://github.com/mgao6767/rdv/releases/latest) and put it anywhere: it is a single file. Packages exist for Windows on x86-64, and for Linux (glibc 2.28 or later) and macOS on x86-64 and ARM.

<details>
<summary>Build it yourself</summary>

With stable Rust 1.100 or later and a C compiler:

```sh
cargo install --locked --git https://github.com/mgao6767/rdv rdv-cli
```

</details>

## Quick start

```sh
rdv init
rdv add -- loans.csv
rdv commit -m "Initial sample"

# ... a script, a colleague or an AI agent changes the file ...

rdv diff                                    # what changed?
rdv commit -m "Add missing loans"           # keep it
rdv checkout --force HEAD~1 -- loans.csv    # or go back
```

Looking into a file and comparing two files need no repository:

```sh
rdv show loans.dta                            # columns and first rows
rdv diff --files loans_v1.csv loans_v2.csv
```

## What it is for

| Goal | With rdv |
|---|---|
| **See what changed between two datasets** | New variables, filtered rows and dropped years are counted as what they are, also when they come together. |
| **Undo a change** | Commit before something rewrites a file, and get it back byte for byte. |
| **Keep every delivery** | Each revised file from a vendor or an agency is a commit. Export any earlier one with `rdv checkout HEAD~5 --output january.csv -- funds.csv`. |
| **Know which data gave a result** | Write the commit ID from `rdv log` next to your results. `rdv verify` checks every stored byte against it. |

**What does not get smaller:** each new version of a Parquet file, a compressed SAS file or a zip usually costs about as much as a full copy, because its bytes are packed already. [What helps](docs/guide.md#tables)

The order of rows matters, so sort two files in the same way before comparing them. A renamed column counts as one removed and one added.

**Planned:** an ID that depends only on the data, so that a colleague can check their own copy, and a file that records it next to your code in Git. Then `diff` for columns of a fixed width and for lists inside Parquet columns.

**Not for:** source code, backups, or files that change completely each time, such as compressed archives and video. The history is linear and stays on one machine.

> [!IMPORTANT]
> rdv is young. Keep a separate backup of data that you cannot replace. A repository on the same disk does not protect against losing the disk.

## Commands

| Command | What it does |
|---|---|
| `rdv init` | Start a repository in this directory |
| `rdv add -- PATH...` | Track files, or all files in a folder |
| `rdv rm -- PATH...` | Stop tracking files. The files and their history stay |
| `rdv status` | Show which files changed. `--exact` reads all of them to be sure |
| `rdv commit -m MESSAGE [-- PATH]` | Store all tracked files as they are now, or only some |
| `rdv log [-- PATH]` | List the commits, or those that changed a file |
| `rdv show FILE` | Show the columns and some rows of a table. `rdv show REV:PATH` takes it from the history |
| `rdv diff [REV [REV]]` | Show the rows and columns that changed. `--limit 0` only counts them, and `--changes 101:200` shows that part of a long list |
| `rdv diff --files OLD NEW` | Compare any two files, without a repository. `rdv diff REV:PATH REV:PATH` compares two files in the history |
| `rdv checkout REV --output DEST -- PATH` | Export an earlier version to a new file |
| `rdv checkout REV [-- PATH...]` | Put earlier versions back in place |
| `rdv revert HEAD` | Undo the last commit with a new one |
| `rdv verify` | Check every stored byte |
| `rdv gc` | Remove what is no longer needed |

Every command takes `--json`, for programs. [The interface](docs/interface.md) says what they can rely on.

A few things to know:

- Close programs that write to your files before a commit or checkout.
- Checkout refuses to overwrite uncommitted changes unless you add `--force`, and never overwrites untracked files. `HEAD` stays at the latest commit.

The [guide](docs/guide.md) covers options, limits, recovery and what rdv does not store.

## How it works

rdv cuts each file into pieces, stores every different piece once, and remembers which pieces make up which version.

```mermaid
flowchart LR
    B["Commit 2"] --> A["Commit 1"]
    A --> P1["Piece 1"] & P2["Piece 2"] & P3["Piece 3"]
    B --> P1 & N["Piece 2, changed"] & P3
```

<details>
<summary><b>The details</b></summary>

<br>

**Cutting.** Pieces are 64 KiB to 1 MiB long. rdv cuts where the last few bytes match a pattern, not at fixed positions. If you insert a row, the cuts after it move along with the data, so only the piece around the row is new.

**Naming.** Each piece is named by the BLAKE3 hash of its contents. Two pieces with the same name are the same data, so rdv stores it once, no matter which file or version it came from. Lists of pieces, lists of files and commits are named in the same way. The name of a commit therefore covers every byte in it.

**Storing.** A new piece is compressed with [Zstandard](https://facebook.github.io/zstd/). In a table, the values of each column are put next to each other first, because they resemble each other. If a piece only changed in part, rdv stores what is new in it, provided the same rows are near where they were in the last version. New pieces are appended to large pack files, which is faster than writing thousands of small ones.

**Publishing.** A commit writes and syncs all new data first. Its last step replaces one small file, `HEAD`, which points to the current state. If rdv stops before that step, the old state still counts. If it stops after, the new one does. A checkout that replaces several files keeps a journal, so the next command can undo or finish it.

**Reading back.** To restore a version, rdv looks up its pieces, unpacks them, checks each against its name and writes them in order. A damaged piece gives an error, never wrong data.

**Using the whole computer.** Many threads read, hash and compress at the same time, within the limit of `--memory`. The names of pieces and commits never depend on the number of threads.

**Comparing.** `rdv diff` reads only the pieces that differ. It pairs equal rows first, then rows that agree in the columns that stayed the same. If a long block came or went, it searches both versions for the place where they meet again.

</details>

## Learn more

[Guide](docs/guide.md) · [Interface](docs/interface.md) · [Measurements](benchmarks/README.md) · [Repository formats](FORMAT.md) · [Changes](CHANGELOG.md)

## Contribute

Bug reports, measurements from other machines and patches are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md). Please report anything that could lose or expose data as described in [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE) © 2026 [Mingze Gao](https://mingze-gao.com), author of [frds](https://frds.io)
