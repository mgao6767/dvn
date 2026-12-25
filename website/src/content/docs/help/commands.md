---
title: All dvn commands
description: Every dvn command in one line each, the ways to name a version, and what the colours in the answers mean.
sidebar:
  label: All commands
---

`dvn help diff` explains the command `diff` with all its options, and so on for each one.

## Every day

| Command | What it does |
|---|---|
| `dvn status` | Say which files changed since the last version |
| `dvn diff` | Show the rows and columns that changed |
| `dvn commit -m "Note"` | Save a version of all tracked files |
| `dvn commit -m "Note" -- FILE` | Save a new version of this file only |
| `dvn log` | List the versions, the latest first |
| `dvn log -- FILE` | List the versions that changed this file |

## Start

| Command | What it does |
|---|---|
| `dvn init` | Look after this folder from now on |
| `dvn add FOLDER` | Track all files that are in a folder now |
| `dvn add FILE` | Track one file |
| `dvn rm --cached FILE` | Stop tracking a file. The file and its earlier versions stay |

## Look

| Command | What it does |
|---|---|
| `dvn show FILE` | Show the columns and the first rows |
| `dvn show HEAD~1:FILE` | The same for an earlier version |
| `dvn diff HEAD~1 HEAD` | Compare two versions |
| `dvn diff --files OLD NEW` | Compare any two files |

## Go back

| Command | What it does |
|---|---|
| `dvn checkout VERSION --output NEW -- FILE` | Write an earlier version to a new file |
| `dvn checkout VERSION --into FOLDER` | Write all files of a version into a folder |
| `dvn checkout VERSION -- FILE` | Put an earlier version back in place |
| `dvn restore FILE` | Throw away the changes to a file since the last commit |
| `dvn revert HEAD` | Undo the last commit with a new one |
| `dvn switch -c NAME` | Start a branch, to try something beside the main line |
| `dvn switch NAME` | Go to a branch. Its files are put in place |
| `dvn branch` | List the branches |
| `dvn tag NAME` | Give the latest version a name |
| `dvn tag` | List the names |

## With Git

| Command | What it does |
|---|---|
| `dvn git on` | Tie Git commits to their data. Once on each computer, with no `dvn init` before |
| `dvn git off` | Stop that |
| `dvn status --lock` | Say whether the data is that of the code |
| `dvn checkout --lock` | Bring the data that belongs to the code |

## Look after the history

| Command | What it does |
|---|---|
| `dvn verify` | Check every stored version |
| `dvn gc` | Remove what is no longer needed. No version is lost |
| `dvn recover` | Put things in order after an interruption. The next command does this by itself |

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
