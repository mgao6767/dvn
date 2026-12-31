---
title: Frequently asked questions
description: Answers about disk space, speed, file size limits, Git, other tools, and what dvn does to your data files.
sidebar:
  label: Questions
---

### Does dvn change my files?

Commands such as `dvn status`, `dvn diff`, `dvn add` and `dvn commit` leave your working data files alone. Commands that put another version in place, such as `restore`, `switch` or `reset --hard`, can replace files or remove them. `dvn rm FILE` deletes the file. `dvn rm --cached FILE` leaves it on disk.

### How much space does it take?

Much less than copies. A generated table with 2 million rows, 79 MB as CSV, takes 15 MB to store. A second version with 100 more rows adds 0.03 MB, and one with 30% of the rows removed adds 2.6 MB. Compressed files such as Parquet and Excel take about a full copy for each version. [All measurements](/developers/measurements/)

### How long does it take?

That same table takes 0.1 seconds to save and up to 0.3 seconds to compare, on a desktop computer from 2022 with a fast disk.

### Is there a limit to the size of a file?

Not one you are likely to meet. Files don't have to fit into memory.

### Do I need to know Git?

No. dvn works on its own. If you do use Git for your code, [the two work together](/guide/coauthors/).

### How does dvn differ from DVC and Dolt?

With **dvn**, you can see which observations changed in a revised survey and restore the exact file your analysis used. Your Stata, R or Python script keeps reading the same file format.

Two common alternatives serve different needs. **DVC** tracks the data and models behind a training run. **Dolt** lets a team review and merge changes to SQL tables. See [dvn and alternative solutions](/guide/compare-tools/) for a side-by-side comparison.

### Can I push and pull with dvn? What about S3?

Yes. You can work offline, then [push and pull](/guide/coauthors/) through a shared folder, SSH or [a web server running dvn](/recipes/share-a-repository-over-https/). With Git integration, [share the data and the Git commit separately](/guide/coauthors/#share-the-history-of-a-git-branch).

You can also [publish a read-only repository](/recipes/publish-a-dataset-on-a-website/) from a bucket served over HTTPS. Others can clone it and pull updates. Direct `s3://` support is planned.

### Why not just put the data into Git?

Git is made for source code. It keeps data as text or as a block without structure, GitHub refuses files above 100 MB, and a comparison shows long lines and not rows and columns.

### Why not a data lake, such as Delta Lake or Iceberg?

They answer another need. A data lake gives versions to tables that pipelines write through its engine, on object storage, with a cluster or a service that someone runs. dvn gives versions to the files you already have, such as `.dta`, `.sas7bdat`, `.xlsx` and CSV, in the folder of your project, with one program and no server. A version of dvn is the same file again, byte for byte, which a replication package needs, and a lock in Git ties it to the code. For petabytes, many writers at once or SQL on an old state, use a data lake.

### Is there a window with buttons?

No. dvn is used by typing commands. AI assistants that can run commands can also do it for you: see [For AI agents](/ai/).

### Does it save by itself?

No. A version is saved when you run `dvn commit`. Add each new file with `dvn add` first. You can do both [at the end of a script](/guide/stata-sas-r-python/#save-a-version-at-the-end-of-a-script).

### Can I delete old versions?

Run `dvn forget FILE` to preview the affected versions and paths. The current commit, branch tips and `dvn.lock` can keep copies. Other paths with identical content can be affected too. Read the preview before using `--force`. [Free disk space](/recipes/free-disk-space/) explains what can be removed and what cannot be undone.

### Can I move or rename the project folder?

Yes. The history is in the folder and moves with it.

### What does it cost?

Nothing. dvn is open source under the MIT licence.

### dvn shows several IDs. Which is which?

| ID | What it names | It changes when | Where you see it |
|---|---|---|---|
| Commit ID | One saved version, with its message, time and author | Anything about the commit differs | `dvn log` |
| Data ID | The files of a version alone: their names and exact bytes | A file is added, removed, renamed or changed in any byte | `dvn log`, `dvn status --lock` |
| File ID | One file's exact bytes | Any byte changes, also when a program only saved the file again | The file `dvn.lock` |
| Table ID | The column names and values of one table | A name or a value changes. Not when rows are sorted or the format changes | `dvn show --table-id` |

dvn works with the first three, and you rarely need to look at them. To cite data in a paper, use the data ID: it proves the exact files. The table ID is an extra for one question: a file was sorted or saved again and is no longer the same file, so does it still hold the same data? See [check that two files hold the same table](/recipes/check-two-files-hold-the-same-table/). It replaces none of the others.

### How do I cite it?

Name the program, its version from `dvn --version`, and the address `https://github.com/mgao6767/dvn`.
