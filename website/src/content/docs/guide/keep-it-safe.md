---
title: Keep your data safe
description: What a version history protects your data from and what it does not, how to back it up, and how to destroy data that must go.
---

dvn protects you from **changes**: a wrong merge, a script that overwrote the file, a correction you want to take back. It doesn't protect you from **losing the computer**, because the history is on the same disk as the files.

## Make a backup

The whole history is in the hidden folder `.dvn` inside your project. If you copy the project folder with everything in it, you have copied all versions too. Include it in the backup that you or your university already make, or copy it to an external disk.

Copy it while no dvn command is running. To check that a copy is complete, open a terminal in it and run:

```sh
dvn fsck
```

It reads every stored version and says `verified` if all of them are intact.

:::caution
Don't delete or change anything in `.dvn` by hand. Without that folder, you still have the present files, but none of the earlier versions.
:::

In a project with Git, `git clean -x` deletes your data files, because Git ignores them. It leaves `.dvn` alone, so everything you committed with dvn comes back with `dvn checkout --force HEAD`. Commit before you clean.

## Sensitive data

- Everything stays on your computer unless you send it somewhere with `dvn push`. dvn has no account and sends nothing by itself.
- The history is not encrypted. Keep the project on a disk that meets the rules for your data.
- **Deleting a file doesn't delete its earlier versions.** They stay in the history, and that is the point of one. When data must be destroyed, use `dvn forget`, described below.

## When data must be destroyed

A licence ends, or a participant asks you to remove their answers. The file on your disk is easy to change, but the earlier versions in the history still hold the data. `dvn forget` takes them out for good.

First save the file as it should stay:

```sh
dvn commit -a -m "without participant 1042"
```

Then ask what would go. This changes nothing:

```sh
dvn forget -- data/survey.csv
```

```text
would forget: 6 versions of data/survey.csv, 48,112,930 bytes
nothing is forgotten yet. The version that HEAD or a branch has stays, the others cannot come back.
  forget them for good: dvn forget --force -- data/survey.csv
```

If that is what you want, run the command it gives you, with `--force`. The version you just saved stays, and all earlier ones are gone. `dvn log` still lists every commit, so you can show what you had and when, but nobody can get the old content back, including you.

To keep no version at all, take the file out of dvn first with `dvn rm --cached -- data/survey.csv` and `dvn commit -m "..."`, and then forget it.

:::caution
dvn removes the data from its own history. It can't wipe the disk the way special tools do, and it doesn't reach your backups or copies on other computers. Check what your agreement asks for.
:::

## If the computer stops in the middle

If the power fails or you close the window while dvn saves, you have the old state or the new one, never half of each. The next dvn command puts things in order by itself.

dvn is young, though, and a real power cut has not been tested. Keep the originals of data that you can't replace.
