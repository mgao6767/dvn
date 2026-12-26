---
title: Keep versions of a CSV file without Git
description: Save versions of a CSV file with add and commit and see what changed between them. No Git, and no copies named final_v2.
---

You have `loans.csv` and you change it from time to time. You want every earlier state back when you need it, without learning Git and without keeping copies under new names.

You need [dvn installed](/start/install/). The example uses a project folder with the file in `data/loans.csv`.

1. Open a terminal [in your project folder](/start/install/#go-to-your-folder) and tell dvn to look after it. You do this once for each project.

   ```sh
   dvn init
   ```

2. Choose just the CSV file. You can repeat this step each time you save it.

   ```sh
   dvn add data/loans.csv
   ```

   ```text title="dvn answers"
   staged 1 file; 197 bytes stored
     added  data/loans.csv
   ```

3. Save the first version, with a note for your later self. `commit` is the word dvn uses for saving a version.

   ```sh
   dvn commit -m "Data as received"
   ```

   ```text title="dvn answers"
   committed acbee3f7e30c  1 added, 0 modified, 0 removed; 0 bytes stored  on main
   ```

4. Work as always. When the file has changed, ask what is different.

   ```sh
   dvn diff HEAD -- data/loans.csv
   ```

   ```text title="dvn answers"
   modified  data/loans.csv  rows: 0 added, 0 removed, 1 changed (329 -> 328 bytes)
     changed in: rate (1)
     #  line  @@   loan  state  year  amount  rate
     1     5  ->   1004  NJ     2021  168000  49.80->4.98
   ```

   Here the rate of loan 1004 went from 49.80 to 4.98.

5. Save the changed file with the same two commands.

   ```sh
   dvn add data/loans.csv
   dvn commit -m "Correct the rate of loan 1004"
   ```

6. List the versions. The latest is at the top.

   ```sh
   dvn log
   ```

   ```text title="dvn answers"
   commit 03423149594d  2026-12-25T03:07:08Z  0 added, 1 modified, 0 removed  on: HEAD, main
     data: 925adef9f610
       Correct the rate of loan 1004
   commit acbee3f7e30c  2026-12-25T03:07:08Z  1 added, 0 modified, 0 removed
     data: 0d52bf03cd52
       Data as received
   ```

The code after `commit` is the ID of a version. Yours are different, and so are the times, which are in universal time (UTC).

The file stays one file under one name. The history is in a hidden folder named `.dvn` inside the project. It is on the same disk as your data, so it protects you from changes, not from losing the computer.

## Related

- [See which rows and columns changed in a CSV file](/recipes/see-what-changed-in-a-csv-file/)
- [Go back to last week's version of a dataset](/recipes/go-back-to-an-earlier-version/)
- [Replace files named final_v2 with one file and its history](/recipes/replace-final-v2-copies/)
- [Your first project](/start/first-project/), the same steps with a sample file to download
