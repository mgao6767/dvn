---
title: Track data files alongside a Git repository
description: Keep large data files out of Git and GitHub, and still record in every Git commit exactly which data the code was run with.
---

Your code is in Git. The data files are too large for Git or GitHub, or must not be uploaded. You want the code and the data to stay together all the same: each Git commit should say which data it belongs to.

rdv keeps the data on your disk. Git gets a small text file, `rdv.lock`, that names each data file by an ID of its content. The data itself never goes into Git.

1. Open a terminal in the folder of your Git project and connect the two. You need no `rdv init` before.

   ```sh
   rdv git on
   ```

   ```text title="Part of what rdv answers"
   on: Git commits say which data they belong to
   ```

   Below this line, rdv lists the files and settings that it wrote.

2. Say which files are data. rdv also tells Git to leave them out.

   ```sh
   rdv add data
   ```

   ```text title="rdv answers"
   tracking 2 files
     data/loans.csv
     data/survey.csv
     added to .gitignore: data/loans.csv, data/survey.csv
   ```

3. Save a version of the data. This is what `rdv commit` does.

   ```sh
   rdv commit -m "Data as received"
   ```

   ```text title="rdv answers"
   committed 9e6965c7a456  2 added, 0 modified, 0 removed; 2,956 bytes stored
     in the next commit of Git: rdv.lock, .gitignore
   ```

4. Save your code in Git as you always do. `rdv.lock` goes along.

   ```sh
   git add -A
   git commit -m "Data as received"
   ```

   ```text title="Git answers"
   [main 26237e1] Data as received
    3 files changed, 14 insertions(+)
    create mode 100644 .gitattributes
    create mode 100644 .gitignore
    create mode 100644 rdv.lock
   ```

Open `rdv.lock` in a text editor to see what Git keeps:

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

When the data has changed, save the data first and the code second:

```sh
rdv commit -m "Correct the rate of loan 1004"
git add -A
git commit -m "Correct the rate of loan 1004"
```

Between the two commits, `git diff --cached` shows what changed in the data as rows:

```text title="Git answers"
data in rdv.lock:
modified  data/loans.csv  rows: 0 added, 0 removed, 1 changed (329 -> 328 bytes)
  changed in: rate (1)
  #  line  @@   loan  state  year  amount  rate
  1     5  ->   1004  NJ     2021  168000  49.80->4.98
```

:::caution
Everybody who can see the Git project can see the names, the sizes and the IDs of your data files, but not what is in them. rdv copies no data to GitHub or to your co-authors. They get the data files from where you usually share them.
:::

## If something goes wrong

**rdv says `skipped: 1 file that Git keeps`.** The data file was put into Git earlier, so rdv leaves it alone. Take it out of Git with `git rm --cached data/survey.csv`, with the name of your file, and run `rdv add data` again. The file stays on your disk. Older Git commits still hold its old content.

## Related

- [Check that a data file is the one the code was run with](/recipes/check-data-matches-the-code/)
- [Compare the data of two Git branches](/recipes/compare-data-between-git-branches/)
- [Work with co-authors](/guide/coauthors/)
- [rdv and Git](/developers/git/), with all details
