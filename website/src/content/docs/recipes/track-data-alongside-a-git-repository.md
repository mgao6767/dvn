---
title: Track data files alongside a Git repository
description: Keep large data files out of Git and GitHub, and still record in every Git commit exactly which data the code was run with.
---

Your code is in Git. The data files are too large for Git or GitHub, or must not be uploaded. You want the code and the data to stay together all the same: each Git commit should say which data it belongs to.

dvn keeps the data on your disk. Git gets a small text file, `dvn.lock`, that names each data file by an ID of its content. Check `git ls-files -- data` before starting. If it lists any datasets, Git already tracks them. Adding a rule to `.gitignore` alone will not change that.

1. Open a terminal in the folder of your Git project and connect the two. You need no `dvn init` before.

   ```sh
   dvn git on
   ```

   ```text title="Part of what dvn answers"
   on: Git commits say which data they belong to
   ```

   Below this line, dvn lists the files and settings that it wrote.

2. Say which files are data. dvn also tells Git to leave them out.

   ```sh
   dvn add data
   ```

   ```text title="dvn answers"
   tracking 2 files
     data/loans.csv
     data/survey.csv
     added to .gitignore: data/loans.csv, data/survey.csv
   ```

3. Save a version of the data. This is what `dvn commit` does.

   ```sh
   dvn commit -m "Data as received"
   ```

   ```text title="dvn answers"
   committed 9e6965c7a456  2 added, 0 modified, 0 removed; 2,956 bytes stored
     in the next commit of Git: dvn.lock, .gitignore
   ```

4. Stage the settings and lock file. Review the list before committing. Stop if it includes any private files.

   ```sh
   git add .gitattributes .gitignore dvn.lock
   git diff --cached --name-only
   git commit -m "Data as received"
   ```

   ```text title="Git answers"
   [main 26237e1] Data as received
    3 files changed, 14 insertions(+)
    create mode 100644 .gitattributes
    create mode 100644 .gitignore
    create mode 100644 dvn.lock
   ```

Open `dvn.lock` in a text editor to see what Git keeps:

```text
version = 1

["data/loans.csv"]
id = "ba8cf70d6cc476c21d2b78568c28146d4efbbb123955e5ce790897b4785398e4"
bytes = 329

["data/survey.csv"]
id = "a3be286e853be4d09b86289d4629f4b8c98ba4fcdd9e44c8106d8374b647b429"
bytes = 8938
```

## From then on

When the data changes, run `dvn add FILE` for any new dataset. Then save the data, stage any changed code by name in Git and check the staged files before committing.

```sh
dvn commit -m "Correct the rate of loan 1004"
git diff --cached --name-only
git commit -m "Correct the rate of loan 1004"
```

Between the two commits, `git diff --cached` shows what changed in the data as rows:

```text title="Git answers"
data in dvn.lock:
modified  data/loans.csv  rows: 0 added, 0 removed, 1 changed (329 -> 328 bytes)
  changed in: rate (1)
  #  line  @@   loan  state  year  amount  rate
  1     5  ->   1004  NJ     2021  168000  49.80->4.98
```

:::caution
Everybody who can see the Git project can see the names, the sizes and the IDs of your data files, but not what is in them. dvn copies no data to GitHub or to your co-authors. They get the data files from where you usually share them.
:::

## If something goes wrong

**A co-author added `dvn.lock` while you had files staged in dvn.** [Keep your staged work before you follow the lock](/developers/git/#when-git-brings-in-a-lock). In 0.6.1 and earlier, move the incoming lock aside before running any command that changes the repository.

**dvn says `skipped: 1 file that Git keeps`.** The data file was put into Git earlier, so dvn leaves it alone. Take it out of Git with `git rm --cached data/survey.csv`, with the name of your file, and run `dvn add data` again. The file stays on your disk. Older Git commits still hold its old content.

## Related

- [Check that a data file is the one the code was run with](/recipes/check-data-matches-the-code/)
- [Compare the data of two Git branches](/recipes/compare-data-between-git-branches/)
- [Work with co-authors](/guide/coauthors/)
- [dvn and Git](/developers/git/), with all details
