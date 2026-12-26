---
title: Save just the correction
description: Keep the eight original loans and fix one rate. Learn what add and commit do, then recover the original CSV beside the corrected file.
sidebar:
  label: 2. Save just the correction
next:
  link: /tutorials/
  label: Choose another tutorial
---

Your colleague confirms that the other changes belong to a different project. You need the rate correction and the original eight loans.

Continue in `loan-check` from [the first lesson](/tutorials/check-a-delivery/). If you skipped it, put <a href="/samples/loans.csv" download>loans.csv</a> in a new folder and [open a terminal there](/start/install/#go-to-your-folder).

## Give the original a name

Paste one line at a time and press Enter. Stop if a line gives an error.

```sh
dvn init
dvn add loans.csv
dvn commit -m "Loans as received"
dvn tag received
```

`init` starts the history in this folder. `add` takes a copy of the file as it stands. This is called **staging**. `commit` saves what you staged with a note. `tag` gives that version a short name, `received`.

Only `loans.csv` belongs to this version. If `loans-corrected.csv` is beside it, dvn calls that file `untracked`. Leave it there.

## Fix one cell

Open `loans.csv` in a plain text editor such as Notepad. Find `49.8` on the line for loan 1004, change it to `4.98` and save under the same name. The line should now read

```text
1004,NJ,2022,320000,4.98
```

Choose the edited file for the next version and check your choice.

```sh
dvn add loans.csv
dvn diff --staged --key loan
```

```text title="dvn answers"
modified  loans.csv  rows: 0 added, 0 removed, 1 changed; 8 rows, 5 columns (228 -> 228 bytes)
  changed in: rate (1)
  #  line  @@   loan  state  year  amount  rate
  1     5  ->   1004  NJ     2022  320000  49.8->4.98
```

Check for **one changed rate and no loans added or removed**. The byte counts can differ if your editor changed the line endings. If you see an extra edit, fix it and repeat both commands above.

Why does `dvn diff` by itself now say `identical`? It compares the file on disk with the copy you just staged. `--staged` compares that copy with the last saved version.

## Save the correction and recover the original

```sh
dvn commit -m "Correct the rate on loan 1004"
dvn checkout received --output original.csv -- loans.csv
```

Open `original.csv` and `loans.csv` side by side. Loan 1004 should show **49.8** in the first and **4.98** in the second. Both should still contain loan 1006.

The next time you change `loans.csv`, repeat `add`, check `diff --staged` and commit. Leave `original.csv` out of the next version by continuing to name the file you want.

## What if you stage the wrong file?

Try it with the spare copy you just made. Suppose you meant to keep `original.csv` only for yourself but accidentally chose it for the next commit.

```sh
dvn add original.csv
dvn status -sb
```

Look for `A` beside `original.csv`. You want to withdraw that choice and keep the file. Run

```sh
dvn restore --staged -- original.csv
dvn status -sb
```

The `??` beside `original.csv` means it is back to being untracked. Open it to check that the original 49.8 is still there. `--staged` changed the selection for the next commit and left the file alone.

Ready to work with somebody else's history? [Pull the revised loans and check the total for 2022](/tutorials/pull-a-revision/).
