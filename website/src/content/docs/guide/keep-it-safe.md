---
title: Keep your data safe
description: What rdv protects you from, and what it doesn't.
---

rdv protects you from **changes**: a wrong merge, a script that overwrote the file, a correction you want to take back. It doesn't protect you from **losing the computer**, because the history is on the same disk as the files.

## Make a backup

The whole history is in the hidden folder `.rdv` inside your project. If you copy the project folder with everything in it, you have copied all versions too. Include it in the backup that you or your university already make, or copy it to an external disk.

Copy it while no rdv command is running. To check that a copy is complete, open a terminal in it and run:

```sh
rdv verify
```

It reads every stored version and says `verified` if all of them are intact.

:::caution
Don't delete or change anything in `.rdv` by hand. Without that folder, you still have the present files, but none of the earlier versions.
:::

In a project with Git, `git clean -x` deletes your data files, because Git ignores them. It leaves `.rdv` alone, so everything you committed with rdv comes back with `rdv checkout --force HEAD`. Commit before you clean.

## Sensitive data

- Everything stays on your computer. rdv has no account and sends nothing.
- The history is not encrypted. Keep the project on a disk that meets the rules for your data.
- **Deleting a file doesn't delete its earlier versions.** They stay in the history. If an agreement says that you must destroy the data, delete the whole project folder with `.rdv` in it, and its backups.

## If the computer stops in the middle

If the power fails or you close the window while rdv saves, you have the old state or the new one, never half of each. The next rdv command puts things in order by itself.

rdv is young, though, and a real power cut has not been tested. Keep the originals of data that you can't replace.
