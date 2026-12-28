---
title: Keep both authors' corrections
description: Practise a rejected push and a merge in two local copies. Compare the edits with the common version and check that both corrections survive.
sidebar:
  label: 2. Keep both corrections
next:
  link: /tutorials/
  label: Choose another tutorial
---

Ann and Bob found errors in different loans. Both saved a new `loans.csv`. If you keep either file as it stands, you lose one correction.

Start in `loan-team/bob` after [taking Ann's rate correction](/tutorials/share-changes/). Use a plain text editor for the changes below.

## Make two independent edits

Go to Ann's folder.

```sh
cd ../ann
```

In Ann's `loans.csv`, change the amount on loan **1001** from `240000` to `245000`. Save and close the file. Send her correction, then go to Bob's folder.

```sh
dvn add loans.csv
dvn commit -m "Correct the amount on loan 1001"
dvn push
cd ../bob
```

In Bob's `loans.csv`, change the amount on loan **1008** from `225000` to `235000`. Save and close the file. Bob has yet to see Ann's edit.

```sh
dvn add loans.csv
dvn commit -m "Correct the amount on loan 1008"
```

## Find out why the push stops

This next command should fail. Try it on its own.

```sh
dvn push
```

Look for `error[not-fast-forward]`. Bob's version lacks Ann's latest commit. A forced push would drop her work from the shared branch. Bring it into Bob's copy instead.

```sh
dvn fetch
dvn log --graph --oneline HEAD...origin/main
```

Look for two commits, one for each correction. A plain `dvn pull` would stop here because neither branch contains the other. Keep both lines of history with a merge.

```sh
dvn merge origin/main
```

This time look for `both modified  loans.csv`. The merge is open. Bob's file still contains his own edit. You decide how to combine the two versions.

## Read the differences from Bob's folder

```sh
dvn diff --base --key loan
dvn diff --theirs --key loan
```

The first comparison starts with the last version both authors shared. It shows Bob's one change to 1008. The second starts with Ann's version and ends with Bob's file. Read the arrows from left to right.

| Loan | Ann's file | Bob's file | Amount to keep |
|---|---:|---:|---:|
| 1001 | 245000 | 240000 | 245000 |
| 1008 | 225000 | 235000 | 235000 |

If you need to start over, `dvn merge --abort` takes you back to Bob's commit. Run `dvn merge origin/main` again to reopen the merge.

## Check both corrections before finishing

In Bob's file, change only the amount for **1001** to `245000`. Leave his correction for 1008 in place. Save and close the file.

```sh
dvn diff --base --key loan
```

```text title="dvn answers"
modified  loans.csv  rows: 0 added, 0 removed, 2 changed; 8 rows, 5 columns (228 -> 228 bytes)
  changed in: amount (2)
  #  line  @@   loan  state  year  amount          rate
  1     2  ->   1001  NY     2021  240000->245000  3.10
  2     9  ->   1008  GA     2023  225000->235000  6.75
```

When you see both changes, mark the file as settled, finish the merge and send it back.

```sh
dvn add loans.csv
dvn merge --continue
dvn push
```

## Read the merge

Stay in Bob's folder. Which commit did Ann and Bob both start from?

```sh
dvn log --graph --oneline -n 4
```

Your commit IDs will differ. The four stars mark four commits.

```text title="dvn answers"
*   200535b83499 (HEAD, main, origin/main) Merge remote-tracking branch 'origin/main'
|\
| * c3f59a319db6 Correct the amount on loan 1001
* | 976242ba0665 Correct the amount on loan 1008
|/
* c420f0dfd5c1 Correct the rate on loan 1004
```

Start at the bottom. Both copies had the corrected rate on 1004. Follow the left line up to Bob's change to 1008 and the right line to Ann's change to 1001. The top star is the merge. Its first parent (`HEAD^1`) is Bob's commit. Its second (`HEAD^2`) is Ann's.

Now check the history of just one amount.

```sh
dvn log --graph --key loan=1001 --columns amount -- loans.csv
```

You should see `240000 -> 245000` in Ann's correction. The merge kept that amount, so the change appears just once.

Now widen the question to the whole file.

```sh
dvn log --graph --oneline -- loans.csv
```

The merge appears because the file combines both corrections. If Bob had accepted Ann's entire file, this log would follow Ann's side. To inspect Bob's earlier edit in that case, run `dvn log HEAD^1 -- loans.csv` from the merge.

## Check that Ann has the same result

```sh
cd ../ann
dvn pull
cd ..
dvn diff --no-index ann/loans.csv bob/loans.csv
```

```text title="dvn answers"
identical: ann/loans.csv and bob/loans.csv
```

You checked two different things. The comparison with `--base` showed both corrections survived. The last comparison showed both authors have the same file.

## What if both authors corrected loan 1001?

Suppose Ann had the receipt for $245,000 and Bob entered $254,000 from a note. Would comparing with `--base` tell you which one to keep?

<details>
<summary>Decide what to do before committing</summary>

The common version tells you where both authors started. It cannot tell you which amount is correct. Compare both edits, check the source document with the other author and settle just that cell. If you cannot settle it yet, abort the open merge and come back to it later. Both commits remain available.

</details>

See [working with co-authors](/guide/coauthors/) for sharing a project between computers.
