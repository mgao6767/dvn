---
title: Compare the data of two Git branches
description: See which rows and columns differ between the data of two Git branches, and let the data files follow when you switch branches.
---

Your Git project has a branch `main` and a branch `robustness`, and the data differs between them. You want to see how. The project is [connected with rdv](/recipes/track-data-alongside-a-git-repository/).

In the example you are on the branch `robustness`, where you changed `data/loans.csv` and saved it with `rdv commit` and `git commit`. `rdv commit` saves a version of the data.

1. Compare your files with the data of another branch. `git:` and a branch name stand for the data that belongs to that branch.

   ```sh
   rdv diff git:main
   ```

   ```text title="rdv answers"
   modified  data/loans.csv  rows: 1 added, 1 removed, 1 changed; columns: ltv added (329 -> 392 bytes)
     changed in: rate (1)
     line 1 was taken as the column names; values in columns that came or went are not compared
              !                                             +++
     #  line  @@   loan  state  year  amount  rate          ltv
     1     5  ->   1004  NJ     2021  168000  49.80->4.98  0.80
     2     8  ---  1007  FL     2022  342000  4.96
     3    13  +++  1013  OH     2023  150000  6.90         0.90
   ```

2. Compare two branches without switching to either of them.

   ```sh
   rdv diff git:main git:robustness --limit 0
   ```

   ```text title="rdv answers"
   modified  data/loans.csv  rows: 1 added, 1 removed, 1 changed; columns: ltv added (329 -> 392 bytes)
     changed in: rate (1)
     line 1 was taken as the column names; values in columns that came or went are not compared
     0 of 3 changes shown. Next: --changes 1:3
   ```

3. Switch the branch in Git, and the data follows.

   ```sh
   git switch main
   ```

   ```text title="Git answers"
   rdv: data/loans.csv is now as rdv.lock says
   Switched to branch 'main'
   ```

   `data/loans.csv` is now the file of `main`.

`git diff main robustness` shows the same table of rows as step 1, under the heading `data in rdv.lock:`.

A Git tag or the ID of a Git commit works in place of a branch name, as in `rdv diff git:v1-submitted`.

## If something goes wrong

**Git prints `rdv: the data may not be as rdv.lock says`.** A data file had changes that you never saved, so rdv left every file as it was. Switch back to the branch you came from. Save the data there with `rdv commit -m "..."` and the code with `git add -A` and `git commit`. Then switch again, and the data follows.

**rdv says `not-held`.** The branch names data that a co-author saved on another computer. Get the file from them and put it in its place. [Getting the data of a branch](/developers/git/#getting-the-data-of-a-branch) has the details.

## Related

- [Get the data that belongs to a Git tag or an old Git commit](/recipes/data-of-a-git-tag/)
- [rdv and Git](/developers/git/)
