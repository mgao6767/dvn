---
title: "What dvn does: version control for data files"
description: dvn keeps every version of your data files and shows which rows and columns changed. The idea in two minutes, without Git.
sidebar:
  label: What dvn does
---

dvn remembers each version you save. You keep working with one file under one name, `loans.csv`, and dvn keeps its history behind it: what it looked like when you received it, after you cleaned it, and on the day you submitted the paper.

With a saved version you can answer three questions.

- **What changed?** dvn shows the rows and columns that differ between two versions. You can also [trace a single loan](/tutorials/pull-a-revision/#trace-one-loan) through every delivery.
- **Can I have the old one?** You get any version back exactly as it was.
- **Is this the right one?** dvn can tell whether a file is the same as the one you used then.

## How you work with it

1. You put your data in a folder and tell dvn to look after it.
2. Work as usual in Stata, SAS, R, Python or anything else. Save the file on disk.
3. Save a version. You can use the same two commands every time you revise the file.

   ```sh
   dvn add loans.csv
   dvn commit -m "Correct loan rates"
   ```

dvn doesn't watch your files or save by itself. A version exists because you asked for one.

## The words

| Word | What it means |
|---|---|
| **Terminal** | The window in which you type commands. On Windows it is called PowerShell |
| **Repository** | A folder that dvn looks after. The history is inside it, in a hidden folder named `.dvn` |
| **Track** | To tell dvn that a file belongs to the history |
| **Stage** | To choose a file, as it is now, for the next version. `dvn add` does this |
| **Commit** | To record the files you staged, with a note. The saved version is called a commit too |
| **`HEAD`** | The current position in the history. `HEAD~1` goes back one commit in the project, `HEAD~2` goes back two |
| **Tag** | A name you give to a commit, such as `submitted` |

If you know Git, you know these already. If you don't, you don't need to learn it.

## Is it for you?

dvn is made for tables that change a little at a time: a new delivery, corrected values, a filter, one more variable. It can keep other files too.

If you need to recover the original file and see which values changed inside it, start with dvn. For a machine learning pipeline or a database you query in SQL, [compare dvn, DVC and Dolt](/guide/compare-tools/) using the same correction.

It is less useful for files that change completely each time, such as zip archives, and it is not a backup. [Keep your data safe](/guide/keep-it-safe/) explains the difference. Co-authors can exchange versions with `dvn push` and `dvn pull`: see [work with co-authors](/guide/coauthors/).

**Next:** [install dvn](/start/install/), then follow [your first project](/start/first-project/).

Prefer to start with a spreadsheet, a script, a Git project or a co-author? [Choose a tutorial](/tutorials/).
