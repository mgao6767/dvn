---
title: All rdv commands
description: Every rdv command in one line each, the ways to name a version, and what the colours in the answers mean.
sidebar:
  label: All commands
---

`rdv help diff` explains the command `diff` with all its options, and so on for each one.

## Every day

| Command | What it does |
|---|---|
| `rdv status` | Say which files changed since the last version |
| `rdv diff` | Show the rows and columns that changed |
| `rdv commit -m "Note"` | Save a version of all tracked files |
| `rdv commit -m "Note" -- FILE` | Save a new version of this file only |
| `rdv log` | List the versions, the latest first |
| `rdv log -- FILE` | List the versions that changed this file |

## Start

| Command | What it does |
|---|---|
| `rdv init` | Look after this folder from now on |
| `rdv add FOLDER` | Track all files that are in a folder now |
| `rdv add FILE` | Track one file |
| `rdv rm --cached FILE` | Stop tracking a file. The file and its earlier versions stay |

## Look

| Command | What it does |
|---|---|
| `rdv show FILE` | Show the columns and the first rows |
| `rdv show HEAD~1:FILE` | The same for an earlier version |
| `rdv diff HEAD~1 HEAD` | Compare two versions |
| `rdv diff --files OLD NEW` | Compare any two files |

## Go back

| Command | What it does |
|---|---|
| `rdv checkout VERSION --output NEW -- FILE` | Write an earlier version to a new file |
| `rdv checkout VERSION --into FOLDER` | Write all files of a version into a folder |
| `rdv checkout VERSION -- FILE` | Put an earlier version back in place |
| `rdv revert HEAD` | Undo the last commit with a new one |
| `rdv tag NAME` | Give the latest version a name |
| `rdv tag` | List the names |

## With Git

| Command | What it does |
|---|---|
| `rdv git on` | Tie Git commits to their data. Once on each computer, with no `rdv init` before |
| `rdv git off` | Stop that |
| `rdv status --lock` | Say whether the data is that of the code |
| `rdv checkout --lock` | Bring the data that belongs to the code |

## Look after the history

| Command | What it does |
|---|---|
| `rdv verify` | Check every stored version |
| `rdv gc` | Remove what is no longer needed. No version is lost |
| `rdv recover` | Put things in order after an interruption. The next command does this by itself |

## How to name a version

| Name | Which version |
|---|---|
| `HEAD` | The latest |
| `HEAD~1`, `HEAD~2` | One or two before it |
| `34a2a329` | The one whose ID begins like this. Use at least 8 characters |
| `submitted` | The one with this tag |
| `git:main` | The data that belongs to this branch, tag or commit of Git |

## What the colours mean

| Colour | Meaning |
|---|---|
| Green | New, or in order |
| Yellow | Changed, or worth a look. The IDs of versions are yellow too |
| Red | Gone or wrong. A suggested command in red destroys something |
| Bold | Read this first |
| Grey | Details that can wait |

The words say the same without colours. If you don't want them, add `--color never` to a command, or set the environment variable `NO_COLOR` to `1` to turn them off for good. Files and other programs that receive the text never get colours.
