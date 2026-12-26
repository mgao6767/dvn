---
title: "What dvn does: version control for data files"
description: dvn keeps every version of your data files and shows which rows and columns changed. The idea in two minutes, without Git.
sidebar:
  label: What dvn does
---

dvn remembers every version of your data files. You keep working with one file under one name, `loans.csv`, and dvn keeps its history behind it: what it looked like when you received it, after you cleaned it, and on the day you submitted the paper.

You can then ask three things:

- **What changed?** dvn shows the rows and columns that differ between two versions.
- **Can I have the old one?** You get any version back exactly as it was.
- **Is this the right one?** dvn can tell whether a file is the same as the one you used then.

## How you work with it

1. You put your data in a folder and tell dvn to look after it.
2. You work as always, in Stata, SAS, R, Python or anything else.
3. Whenever the data is in a state worth keeping, you save a version with a short note, such as "Winsorise at 1%".

dvn doesn't watch your files or save by itself. A version exists because you asked for one.

## The words

| Word | What it means |
|---|---|
| **Terminal** | The window in which you type commands. On Windows it is called PowerShell |
| **Repository** | A folder that dvn looks after. The history is inside it, in a hidden folder named `.dvn` |
| **Track** | To tell dvn that a file belongs to the history |
| **Stage** | To choose a file, as it is now, for the next version. `dvn add` does this |
| **Commit** | To save a version, with a note. `dvn commit -a` takes all tracked files as they are now. The saved version is called a commit too |
| **`HEAD`** | The latest commit. `HEAD~1` is the one before, `HEAD~2` the one before that |
| **Tag** | A name you give to a commit, such as `submitted` |

If you know Git, you know these already. If you don't, you don't need to learn it.

## Is it for you?

dvn is made for tables that change a little at a time: a new delivery, corrected values, a filter, one more variable. It can keep other files too.

It is less useful for files that change completely each time, such as zip archives, and it is not a backup. [Keep your data safe](/guide/keep-it-safe/) explains the difference. Co-authors can exchange versions with `dvn push` and `dvn pull`: see [work with co-authors](/guide/coauthors/).

**Next:** [install dvn](/start/install/), then follow [your first project](/start/first-project/).
