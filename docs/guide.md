# Guide

The [README](../README.md) shows the everyday commands. This page explains how they behave and what the options do. Scripts and AI agents find what they can rely on in [the interface](interface.md). To keep data and code together, see [dvn and Git](git.md).

New repositories use content-defined chunking, deduplicate across paths and revisions, compress suitable chunks with Zstandard, and store sparse edits against an earlier block when that saves space. Each delta chain has at most two links, and a long run of small edits keeps reusing the same nearby base. Fixed 256 KiB blocks are also available for aligned workloads. The repository records that choice at initialisation.

## Commands

**Checkout keeps HEAD at the latest commit.** A whole-tree checkout restores the selected revision's tracked set. A path-limited checkout changes only those paths. Commit the restored bytes to record another revision. `revert HEAD` on a clean tree creates a new commit with the parent's tree.

- `add` registers files, and every file below a folder. Commit reads the bytes then present on disk. `rm --cached` schedules untracking and preserves working bytes.
- `status` says for each file whether it changed. A file of another size did. A file of the same size with another time is read, and one with the same size, time and identity is taken as unchanged. `status --exact` and commit read every file.
- `show FILE` shows the columns and the first 20 rows of a CSV, SAS, Stata, R or Parquet file or of other text, from the disk or, as `show HEAD~3:loans.dta`, from a commit. `--rows 501:520`, `--limit`, `--columns` and `--full` choose what to show.
- `commit -m MESSAGE -- PATH` commits only these files and does not read the others, which keep their changes for a later commit.
- `log -- PATH` lists only the commits that changed a file.
- `diff` shows the rows that differ as a table, for delimited text, SAS, Stata, SPSS, R, Parquet and Feather files. [How to read it](#reading-a-diff). Without revisions it compares the working files with the last commit, `diff REV` compares them with another one, and `diff A B` compares two commits. [Any two files](#comparing-any-two-files) can be compared as well. An old row and a new row at the same place count as one changed row if their first fields are equal or if at least half of their fields are. The first line of each file counts the rows and names the columns that were added or removed. The first line gives the column names if none of its fields is a number and the row below it has one, or if an option asks for a column that is among them. Otherwise columns go by number. Rows of which only the line break changed are counted and not listed. Lines without columns, such as JSON lines, are shown whole.
- If the columns of a table have other names or another order than before, rows are compared by the names both versions share. A renamed column counts as one removed and one added, unless [`--rename`](#rows-in-another-order-new-names-and-rounding) says what it is: `diff` does not guess. SAS and Stata files are compared in the same way, with dates and numbers written out. What was not compared is said: the long strings of a Stata file, for example, or that a SAS file holds rows marked as deleted, which `diff` does not tell from the others. Compressed SAS files (`COMPRESS=CHAR` or `BINARY`) are unpacked while they are compared, also against a version that is not compressed or compressed in the other way.
- For Parquet, `diff` unpacks the columns whose stored bytes differ and compares their values. Columns that are only stored in another way, for example after a change of the compression level, are named as such. Columns that hold lists or structures are not compared, and `diff` says whether their stored bytes differ. Where the values of a column cannot be read, because it is packed with Brotli or has pages above 16 MiB, `diff` shows no table. It names the columns whose stored bytes differ and gives the reason.
- For R, `diff` and `show` read data frames, tibbles and data tables that `saveRDS` wrote, packed with gzip as by default or not packed. Values are compared, not types: a factor that became text or an integer that became a double is named, and its rows count as equal. So are other levels, labels and other attributes, and numbers that R keeps as names of the rows. Row names that are text are a column of their own, `row.names`. Times are shown in UTC. Columns that hold lists, matrices, complex numbers or raw bytes are not compared, and `diff` says whether their stored bytes differ. Files of `save` (`.RData`) and those packed with `xz`, `bzip2` or `zstd` are only stored. To compare packed files that hold more than 8 MiB, `diff` takes about 0.3 MiB per column on top of `--memory`, and it reads at most 4,096 columns. Files that are not packed have neither limit. Nothing unpacked is written to the disk.
- For Feather, `diff` and `show` read files of version 2, which are Arrow files, as `write_feather` of R and `to_feather` of pandas write them, packed with LZ4 or Zstandard or not at all. Values are compared, not types: an integer that became a double is named, and its rows count as equal. Categories are compared by their values, times of any unit by the moment they mean. Columns that hold lists or structures are not compared, and `diff` says so. A file is in batches of rows, and one batch at a time is unpacked into memory, so a file that was written as one batch of many gigabytes needs a higher `--memory`. Feather files of version 1 are not read.
- For SPSS, `diff` and `show` read system files, `.sav` and `.zsav`, however their rows are packed. Numbers are shown as they are stored, and so are those that have labels: a row says `1`, not the label that SPSS shows for it. Dates and times are written out. A missing number is `.`, and the ranges that a variable declares as missing are not applied. Texts are compared without the blanks at their end. If only labels, formats or other parts of the dictionary differ, `diff` says so and the rows count as equal. A row of such a file is found by reading the rows before it, so `diff --key` on a file of many gigabytes takes longer than on a Stata file.
- For Excel, `diff` and `show` read one sheet of an `.xlsx`, `.xlsm`, `.xlsb` or `.xls` workbook: the one that `--sheet NAME` names, or the first one that is not hidden. Its table reaches from the first to the last row and column that hold a value, and its first row gives the names if it holds only texts above a row with a number, as in a CSV file. Values are taken as they are stored and not as they are formatted: a number with all its digits, a date as `2024-02-29`, and of a formula its last result. A text that reads like a number, a date or `TRUE` starts with an apostrophe, as Excel marks it, so `5` and `'5` are told apart. A line break in a cell is written `\n`. `diff` also names the other sheets that differ, came or went. Formulas, formats and charts are not compared. A workbook is read into memory, so one that needs more than a quarter of `--memory`, or more than 1 GiB, is not read. For an `.xls` file, which is read as a whole, that is a file above a sixteenth of this. Binary workbooks (`.xlsb`) and those with a password are only stored.
- What lies between two listed rows was compared and is the same in every column that both versions have. The list is not always the shortest one: a block of rows that moved a long way shows as removed and added. Every change has a number, and [any part of a long list](interface.md#a-part-or-all-of-it) can be asked for. `--limit N` caps the changes listed per file, 100 unless you say otherwise, and the counts stay exact.
- In text files each row has the number of its line, counting from 1. A quoted value with a line break makes a row take several lines. In SAS, Stata, R and Parquet files the first row of data is row 1, and so it is in a sheet of a workbook, below the names. A removed row has the number it had in the old version. Numbering means counting the line breaks before a row, so `diff` does it by itself only if that reads at most 1 GiB of the file, and gives the byte where the row starts otherwise. In a compressed SAS file the rows on the pages before a row have to be counted, with the same limit. `--numbers` counts in any case.
- A file with a zero byte or a line longer than 4 MiB where it is compared is not taken for lines. `diff` then gives its sizes and how many bytes its changed chunks hold.
- `diff --stat` prints one line per file from repository metadata and reads no content. `--regions` describes chunk alignment. `--bytes` narrows each unmatched region to a list of byte edits. Copying the unchanged bytes and substituting the listed ranges turns the old file into the new one. It also counts `positional_bytes_changed`, which compares equal offsets and so counts nearly everything after an insertion. Neither list is a minimal edit script. `--limit N` caps each list per file, and the counts stay exact.
- `checkout REV --output DEST -- PATH` writes one file as it was to a new place, and `--output -` to stdout. `checkout REV --into FOLDER` writes every file of that version below a folder, each at its path, or only the PATHs that follow `--`. It replaces no file: if one of the places is taken, nothing is written. `checkout --force REV -- PATH` can recover a missing tracked file in place or discard pending bytes. Export refuses an existing destination. Checkout and export both protect untracked files.
- `gc --dry-run` reports reclaimable apparent file lengths. `gc` verifies reachable history before collecting obsolete state, abandoned objects and recognised temporary files. GC also combines adjacent small packs, leaves packs of 256 MiB or more alone while everything in them is in use, verifies their complete history, and publishes the new catalogue before collecting superseded packs.
- The history is the folder `.dvn`. A copy of it is a backup, also one from a program that leaves out empty folders: dvn makes those again. In a Git repository, [Git leaves `.dvn` alone](git.md#what-dvn-git-on-sets-up).
- `bundle`, `import`, `remote`, `push` and `fetch` take versions to another repository. [Bundles and remotes](#bundles-and-remotes).
- `dvn --help` lists commands and revision syntax. `--json` works with every command. [Its lines, the exit codes and the names of errors](interface.md)

## Comparing any two files

```console
$ dvn diff --files old.csv new.csv               # two files on the disk, no repository needed
$ dvn diff HEAD~3:prices.csv HEAD:prices_v2.csv  # two files in the history
```

- The output is the same as for two versions of one file, with both names in the first line, and all options work as usual.
- `--files` reads both files whole, also with `--stat`, because nothing is recorded about them. It writes nothing, and it stops with an error if a file changes while it is read.
- In `REV:PATH` the path is relative to the current folder, as everywhere in dvn.
- The order of rows matters, because a dataset in another order is another file. Rows are paired in the order of the files. Added columns, filtered rows and dropped years do not disturb that: rows without an equal partner are paired by the columns that stayed the same. Two files that are sorted differently show most rows as removed and added, unless [`--key`](#rows-in-another-order-new-names-and-rounding) says which rows belong together.
- Delimited text is compared with delimited text, Parquet with Parquet, R files with R files, workbooks with workbooks, and SAS and Stata files also with each other, by the names of their columns. For other pairs, such as CSV and Parquet, `diff` says that the formats differ. If two text files separate their columns with different characters, whole lines are compared.

## Data that must be destroyed

A history keeps every version, and `dvn rm --cached` only stops tracking a file. When a licence ends or a person asks to be removed, the old versions have to go as well:

```sh
dvn commit -m "without the withdrawn participants"   # the version that stays
dvn forget -- data/survey.csv                         # lists what would go
dvn forget --force -- data/survey.csv                 # does it
```

`forget` takes out every version of the file that the last commit does not hold. To leave none, take the file out first: `dvn rm --cached -- data/survey.csv`, then `dvn commit`, then `forget`. A folder stands for all files that were ever in it.

- Commits keep their IDs, and they keep the name, the ID and the size of what was forgotten. `dvn log` is unchanged. Asking for the content gives the error `forgotten`, and `dvn verify` counts such versions apart.
- What goes is the content that only these versions had. Rows that a later version still holds are part of that version and stay. Newer versions that were stored as differences from a forgotten one are stored again on their own.
- If another file held exactly the same content in some commit, it is forgotten there too, and `forget` names that file. If a file of the last commit or `dvn.lock` still holds it, that version stays, and `forget` says so. A version that a branch or a tag of Git names in its lock goes like any other, and `forget` lists those branches and tags first.
- A commit of the same content brings it back for every commit that names it.
- The working files are never touched. If `forget` is stopped, the versions count as forgotten from then on, and `dvn gc` or the same command removes what is left.
- dvn deletes its own files. It cannot wipe the drive, and it does not reach backups, copies or `dvn.lock` files in Git, which keep the ID and the size but no content.
- A version of dvn before this one takes a forgotten version for damage.

## Bundles and remotes

A repository has one line of commits, and that stays so. What travels is content: the versions of files, each named by an ID that depends on its bytes alone and is therefore the same everywhere. A version that arrives is added to the line as a commit of its own. Nothing merges two lines, and there is no server, no account and no locking.

**A bundle** is one file. `dvn bundle --output FILE` puts every commit into it, and `dvn bundle REV... --output FILE` the versions that are named, also as `git:REV`. `dvn import FILE` reads every chunk, compares it with its ID, and only then adds the commits. The file is a tar archive of records that are named by their IDs, and it is the same for the same versions.

`--since REV` leaves out what the receiver has: the content of that version and of the commits before it, and without a named version those commits as well. A chunk that is stored as its difference from an older one then goes as that difference. If the receiver does not have the older one, `import` takes nothing and ends with `incomplete-bundle`, which names what to ask for: a bundle of every commit.

**A bundle on the web.** `dvn import URL` takes a bundle from an `https` or `http` address, and `dvn checkout --lock --from URL` does that and then puts the files in place that `dvn.lock` names. So a replication archive that hosts single files can hold the data of a paper: publish the bundle of the submitted commit, `dvn bundle git:v1-submitted --output data.dvnb`, and give its address in the README of the code. This is the only place where dvn uses a network. It sends one request for one file, follows redirects, sends no data and no credentials, and what arrives is written to the repository's own temporary folder and checked like any bundle. An address that needs a login is not supported: download the file in the browser and import it. If it fails, the error is `download-failed`, and its message leaves out what follows `?` in the address.

Why differences, and not whole chunks? Measured on a CSV file of 1.5 million rows with three versions: the first, one with 300 values corrected, 2,000 rows dropped and 5,000 added, and one with a new column. The repository takes 26.9 MB for all three, and 2.2 MB of that for the third.

| Bundle of the third version for whoever has the second | Size |
|---|---:|
| With every chunk that a difference builds on | 26.8 MB |
| With every chunk written whole | 28.8 MB |
| With the differences as they are stored, which is what dvn does | 2.2 MB |

**A remote** is a folder with a name: `dvn remote add NAME FOLDER`. `dvn push` sends every commit that the folder does not have, and `dvn fetch` takes every version that is not here. With one remote the name can be left out. The folder must lie outside the repository.

The folder holds only files that are named by the ID of what they hold and that are never written again:

| Folder | Holds |
|---|---|
| `pushes` | One record for each push. It names the versions and the packs that came with them |
| `packs` | The chunks, as in a repository |
| `manifests` | The lists of files and of their chunks |
| `forgotten` | Records of content that was taken out for good |

A push writes the packs, then the lists, and last its record. Until that is there, the folder is to every reader as it was, so a push that is cut off at any point leaves files that nobody reads. Two pushes at the same time write different files, or the same file with the same bytes: neither can damage the other, and a version that both sent is taken once. This is what makes a folder safe that Dropbox, OneDrive or a similar service copies. A record that has arrived before its packs counts as not there yet: `fetch` takes what is whole, says how many versions are `waiting`, and takes those the next time. Files with other names, such as the conflict copies of a service, are not read. If a file of the folder is lost, the next `push` of somebody who has the versions that needed it sends them again.

So keep the repository itself, the folder `.dvn`, out of a folder that such a service copies, and put the remote into it.

- **Privacy.** A bundle and a remote hold the data in full and are not encrypted. Whoever can read them can read the data.
- **Forgotten data.** `import` and `fetch` do not bring back content that `dvn forget` took out here: the version comes, its file stays forgotten, and the answer says so. `dvn forget --force --remote NAME PATH...` also takes all that was forgotten here out of the remote, and the remote then refuses it from everybody. Packs that held it are written again without it, and a chunk that was stored as its difference from one that goes is first written whole. Nobody may push meanwhile, and `push` sends nothing while a record in `forgotten` cannot be read yet, so that nothing of it goes back. dvn cannot reach the copies of the folder on other computers before the service has copied the change, the older versions that such a service keeps of every file, or the repositories of those who fetched before: each of them has to forget as well.
- **Growth.** A remote only grows, apart from forgetting. To make one small again, start a new folder and push to it from a repository that has everything.
- **The same kind of repository.** Both sides must be made with the same `dvn init --profile` and `--storage`, which is so by default. Otherwise the command ends with `other-format`.

## Rows in another order, new names and rounding

```console
$ dvn diff --key loan,year                pair rows by their values in these columns
$ dvn diff --rename rate int_rate         a column that has another name now
$ dvn diff --tolerance 0.001              numbers this close to each other are equal
```

These options of `diff` work together, with every table that it can compare, and with `--files`.

- **`--key COLUMNS`** pairs the rows whose values in these columns are the same, wherever they stand. Together the columns must tell all rows of a version apart. If they do not, no rows are compared, and `diff` names two rows that have the same key and counts the others. Changed and added rows are listed in the order of the new version, and the removed ones after them. A note says if the rows that both versions have are in another order. In text files, keys are compared as they are written, so `7` and `007` are two keys unless `--key-numbers` is given. `diff` reads both versions whole. It keeps 128-bit fingerprints of the rows and sorts them in as many rounds as `--memory` asks for, and writes nothing to the disk.
- **`--rename OLD NEW`** compares a column of the old version with one of another name in the new version. Repeat it for more columns. The names are given on their own, so they need no quotes for a comma. The table heads the column with `old->new`, and other options take either name. If exactly one column went and one came, `diff` prints the option that would pair them, but does not use it.
- **`--key-numbers`** takes two values of the key for the same if they are the same number, however it is written: `7`, `007`, `7.0` and `70e-1`. Every digit counts, so two long identifiers that differ only in their last digit stay apart. A value that is no number is compared as it is written. The key column then counts as changed in the rows where the writing differs. Use it for identifiers that one program wrote with leading zeros and another without.
- **`--tolerance NUMBER`** takes two numbers for equal if they differ by no more than this. A row without another difference is then not listed and not counted as changed. Notes say how many values were equal only in this way, by column, and give the largest difference in each column, including those above the tolerance. `--tolerance 0` accepts numbers of the same size that are written differently, such as `4.5` and `4.50`. Missing values, dates and text are compared exactly, and so are codes with leading zeros in text files, such as `007`. Without the option, every comparison is exact.

With `--key` or `--tolerance`, or if a column is renamed in it, a delimited text file is read as a table: every line must have as many values as the first one, and a value in quotes equals the same value without them. If a line does not fit, `diff` names it and compares no rows.

**Names of columns** can hold spaces, commas, quotes and anything else. `--key`, `--columns` and `--changed-in` take lists that are written like a line of a CSV file: a name with a comma goes between double quotes, and a double quote inside it is written twice. Put single quotes around the list for the shell: `--columns 'loan,"rate, adjusted"'`. The number of a column, counted from 1, works in place of its name, unless a column is called that. Names are compared exactly, also in capitals and spaces, and the error for an unknown one names a similar column if there is one.

## Storage and CPU options

- `dvn init` selects compact storage and the pinned Gear scanner with a 64 KiB minimum and 1 MiB maximum. In the 64 MiB insertion test, this used 8,453 additional repository bytes. Fixed blocks used 44,536. Select `dvn init --profile fixed` for faster first commits of aligned data. `--storage raw` selects the independent-block control. Both choices apply for the life of the repository.
- `dvn help COMMAND` or `dvn COMMAND --help` lists the options of a command. Options come before `--` and file names after it, so a file may have a name that looks like an option. A value follows its option after a space or `=`. Whatever dvn does not understand changes nothing and ends with exit code 2.
- `--threads`, `--memory` and `--drive` work with every command that opens a repository and with `diff --files`, before or after its name. `DVN_THREADS`, `DVN_MEMORY` and `DVN_DRIVE` set the same things, and options win over them. `DVN_AUTHOR` says who commits, as `Name <email>`. Without it dvn takes who Git would take: `GIT_AUTHOR_NAME` and `GIT_AUTHOR_EMAIL`, then `user.name` and `user.email` of Git's configuration. With `DVN_AUTHOR` empty, or without any of these, commits name nobody. By default, dvn uses one worker per logical CPU, up to 64. Its default memory follows from the threads and from the memory of the computer: what the threads can use, at least 128 MiB, but no more than an eighth of the computer's memory or of the container's limit, and not below 64 MiB. With 20 threads that is 288 MiB. More than 20 workers have not been measured on a machine with that many processors.
- `--memory 64MiB` limits buffers, queues, read-ahead and caches together. The least is 32 MiB. dvn counts the bytes on their way through the workers, so long chunks slow it down instead of exceeding the limit. Lists that grow with the number of files and chunks come on top: file lists, the chunks of the old version in a commit, diff alignment and the marks for verification.
- `--drive auto|ssd|hdd` says what holds the repository. An SSD gets two packs side by side for commits over 32 MiB if memory allows. A hard disk gets one, written in long pieces. Windows and Linux report the kind of drive. On a Mac with a processor of Apple, the built-in drive is known to be an SSD. Other drives of a Mac and some virtual machines do not report it, and such a drive is treated like a hard disk, so use `--drive ssd` there if it is one. On an SSD, the hard disk setting made first commits 10 to 46% slower.
- Workers read, hash, compress and search for Gear boundaries. Other threads write, checksum and sync the packs. Boundaries from the previous commit are checked in parallel and reused, which `status --exact` and working-tree diffs also do. Small files are shared out whole. IDs and restored files do not depend on any of these settings. What a large file builds on does not depend on them either, so packs differ at most by a few bytes, where one is full earlier. `--device auto` and `cpu` both select the CPU.
- Rows are compared only where chunks differ, through windows of at most 4 MiB on each side, so memory does not grow with the file. A changed stretch of 16 MiB or more is cut into parts where both versions hold the same lines, rows with the same first fields, or rows that agree in every column but the ones that changed, and workers compare the parts side by side. The cuts are looked for where the old lines should be in the new version. If they are not there, because a long block came or went, both versions are read once more and a sample of their rows, the same for every run, shows where they belong together. A cut in the wrong place can make the list longer, never wrong, and the output does not depend on the number of workers or on the memory limit. Where hardly any rows pair, as in a table whose rows came in another order, there are few places to cut, so few workers do the comparing. A zero byte where the versions first differ ends the comparison, so a changed binary file costs what `--stat` costs.
- `diff --stat` between two commits opens only the manifest pages that differ, plus the old snapshot's leaf pages to count new object IDs. Diff aligns unique anchors and refines repeated-chunk gaps with a bounded Myers search. Byte comparison and sparse patches select a supported CPU vector kernel at runtime. On large, ambiguous gaps the alignment may contain a single replacement. The positional count remains exact.
- `python scripts/package.py` in a source checkout builds a native archive in `dist`, includes third-party notices and verifies the extracted executable by restoring two revisions. Packaging requires Python 3.12 or later.

## Reading a diff

```console
$ dvn diff
modified  loans.csv  rows: 1 added, 1 removed, 1 changed; columns: start added; grade removed (72 -> 106 bytes)
  changed in: rate (1)
  line 1 was taken as the column names; values in columns that came or went are not compared
           !                 ---                +++
  #  line  @@   loan  state  grade  rate        start
  1     3  ->     42  NY     B      4.16->9.99  2021-03-01
  2     4  ---   100  TX     C      3.95
  3     4  +++    55  WA            3.1         2022-05-01
```

The marks are those of the [Tabular Diff Format](https://specs.frictionlessdata.io/tabular-diff), with the number of each change and of its row in front:

| Mark | Meaning |
|---|---|
| `#` | The number of a change, for `--changes` |
| `@@` | The column names |
| `!` | What happened to the columns: `+++` added, `---` removed, `:` moved. This line is there only if something did |
| `+++` | An added row |
| `---` | A removed row, with the number it had in the old version |
| `->` | A changed row. A changed cell reads `old->new`. The arrow gets longer if the row already holds one |
| `...` | Columns that are left out |

- **Width.** The table is as wide as the terminal, or 120 characters in a pipe. `--width N` sets it. Where not all columns fit, the first one and those with changes come first, long values are shortened to the part that differs, and a line says how many columns with changes are missing.
- **Colour.** Every command uses the same colours: green for what is new or in order, red for what is gone or wrong, yellow for what changed or needs a look, bold for what to read first and grey for what can wait. A suggested command that destroys something is red. `--color always` or `never` overrides the choice that dvn makes by itself, which is no colour in a pipe or with `NO_COLOR` set. The words are the same with and without colours.
- **A column that changed in every row** is shown by its first five rows and one line that says so.
- **Nothing shortened.** `--full` gives every column of a change its own line, and `--changes 2 --full` does so for one change.
- The table is for reading. For programs, `--json` gives every changed row with all its values.

## What a new version takes

dvn reuses whole chunks and small edits at the same place. Where rows were inserted or removed, or columns were added, removed, moved or recomputed, a commit compresses a chunk against the chunks that held the same rows before, so only what is new takes space. In a generated table of 79 MB that takes 15 MB to store, 100 inserted rows added 0.03 MB and all columns in another order 1.4 MB. [Measurements](../benchmarks/README.md#tables)

- **Where a commit looks.** In the last version of the same file. The first chunk that is new makes it look for a few short stretches of the new version in the old one: first where they should be, then further away, then in a few chunks from all over the file. In files of many GiB that last step can miss a block that changed places. The places it finds tell where the rest was, also where rows were screened out unevenly or whole blocks came, went or changed places. If hardly anything is found, it stops looking. Rows in another order are mostly stored again, since each chunk then has rows from everywhere. So is content from another file, unless whole chunks of it still match. Random or already compressed bytes are stored as they are.
- **A chunk builds only on chunks that are stored whole,** at most four of them. That keeps reading fast, and it has a price: what a chunk holds beyond the chunks it builds on is stored again when a later version changes that chunk once more. When more than half of a chunk, or two thirds in a table, would be stored that way, the chunk is stored whole instead and later versions build on it. So a file that grows by a little with every commit pays for the rows of its last chunk more than once: in a test of twelve such commits, less than three times the new rows. What a commit pays beyond the new rows is never more than that one chunk.
- **The same commands store the same bytes.** Other limits for threads and memory change at most how chunks are shared out among packs, or in the fixed profile which old block one is tried against. IDs, the log and exported files never differ.

## Tables

Nothing needs to be set. dvn looks at the header of a file, or at its lines, and packs the columns of a table together. A file that it does not recognise, or recognises wrongly, is stored and restored exactly as well and only takes more space.

| Format | Recognised | Stored by its bytes only |
|---|---|---|
| Delimited text: comma, tab, semicolon or bar | Lines with the same number of fields. Quoted values may hold the delimiter | Text without delimiters, JSON lines, and lines that a quoted line break splits |
| SAS `sas7bdat` | Files written without compression, 32 and 64 bit. Rows that SAS marks as deleted are still in the file, and are left out as SAS leaves them out | Files written with `COMPRESS=`. Their rows have no fixed places |
| SAS transport `xpt` | Versions 5 and 8 with one table in the file. Version 5 is what NHANES and the FDA use, version 8 has longer names. To see that no second table follows, `diff` and `show` read such a file to its end once. In version 5, rows of nothing but blanks at the very end may be what fills up the last record, as SAS takes them. Version 8 counts its rows | Files with several tables |
| Stata `dta` | Versions 102 to 119, which is every Stata. Before version 113, of Stata 8, a file has one missing value, `.` | Long strings (`strL`) |
| R `rds` | Files of `saveRDS(..., compress = FALSE)`. Their columns lie one after another, so those that did not change are found as they are | Files that R packs, which it does by default |
| Parquet, Excel workbooks, `csv.gz`, zip and other packed files | | All of them: their bytes are already packed |

**Packed files hide what stayed the same.** After one more row, most programs write nearly every byte of a packed file differently, and then every version costs as much as the first. If you can choose, keep the file that dvn tracks unpacked: dvn packs it anyway. Where you want packed files, these settings keep the change small:

- **Parquet from Python:** `pq.write_table(table, path, compression="snappy", use_dictionary=[...text columns...], use_content_defined_chunking=True)` with pyarrow 21 or later. A few inserted rows then change a few pages and not all of them. The file gets a little longer. Keep the size of the row groups the same from one version to the next.
- **Gzip:** `gzip --rsyncable`. An edit of a packed CSV file then cost 0.01 MB instead of 4.9 MB.
- **SAS:** `options compress=no;` for the datasets that dvn tracks.
- **R:** `saveRDS(table, path, compress = FALSE)`. After one value changed and one of 3 million rows was removed, the new version cost 1.4 KB instead of 58 MB. The file itself is larger on the disk.

## Publication and recovery

Commit publishes an immutable state through a final atomic HEAD replacement. Readers take a shared OS lock and writers take an exclusive lock. A checkout or revert reconstructs and validates changed files before moving any working file. Its journal records the expected old and new contents, backup locations and intended state. Checkout preflights free space on each affected filesystem. On a separate Unix mount it stages replacements and backups beside the destination, so each rename stays on its filesystem. Recovery also works when the old and new tracked sets differ.

The next repository open recovers an interrupted checkout under the writer lock. `dvn recover` runs this explicitly. Files edited after the interruption keep their new contents.

One case needs your help: the checkout moved a file aside, stopped before publishing, and another program then wrote a different file in its place. Recovery changes nothing and names the file. Move that file to a new name and run `dvn recover` to put the original back. Until then `log`, `diff`, `verify` and `checkout ... --output` still work with a warning, and commands that change the repository exit with code 3.

Keep external writers closed during operations. The scanner checks file identity, length and timestamps before and after reading and once more before commit publication. Several independent files still require a quiescent dataset for a coherent snapshot. The portable path checks assume other processes cooperate during the final rename window.

The repository preserves regular file bytes and relative UTF-8 names. Filesystem metadata, alternate streams, link topology and sparse allocation are outside the stored identity. Historical bytes remain readable after untracking. A separate backup is required for device loss.

## Verification and measurements

The CLI tests drive real processes in disposable directories. They cover the four-commit workflow, overwrite/delete/export, cross-file reuse, concurrent commits, corrupt payloads, dirty worktrees, missing files, untracked collisions, read-only files, replayed byte edits, recovery after individual checkout renames and edits made between a crash and recovery. Test builds enable a fault-injection feature through a dev dependency. Normal release builds omit it.

Core tests feed mutated records to every parser, flip each byte of a pack and its index, check fixed and Gear boundaries against fragmented reads, page sharing across multiple levels, malformed records and patches, SIMD tails, and alignment against an independent LCS oracle. CLI tests recover sparse delta chains across interrupted compaction, and check that changing worker count or storage encoding preserves file IDs.

The workspace has been tested on Windows x86-64 on NTFS and Ubuntu x86-64 under WSL. The 1,000-generation history benchmark recovered four sampled revisions after compaction. A metadata-only test built and traversed a logical 1 TiB manifest. Additional tests restored two revisions beyond 4 GiB and exercised low-space refusal and interrupted checkout across Linux mounts. Apple arm64 has a cross-target compilation check and a native CI job. Files are synced before publication, Unix syncs directory entries and Windows requests write-through renames. Power-cut durability and network filesystems require separate validation.

Every repository has format 1. Its header records the chunk profile and whether storage is compact or raw, both chosen at `init` and kept for the life of the repository. Repositories stream manifests as immutable 256-way pages. The lookup cache takes about a twentieth of `--memory` and at most 64 MiB, plus a prefix table per active pack. Up to eight open pack handles serve interleaved delta and base reads. Verification marks reachable objects and delta bases with one bit per pack entry. 

## Experimental and missing parts

- **CUDA backend.** `cargo build --release -p dvn-cli --features cuda` adds `commit --device cuda`. It loads the installed NVIDIA driver at run time and gives the same IDs as the CPU. It did not make commits meaningfully faster, so `auto` uses the CPU and the packaged release leaves it out. After changing `dvn-cuda/src/kernel.cu`, run `python scripts/build-ptx.py PATH_TO_NVRTC_LIBRARY`.
- **Clone-backed storage** is not built. `dvn-bench clone` compares it with copies and dvn on a volume that supports block cloning. None was available.
- **Packed patch descriptors and content-defined manifest pages** are not built. Storage growth meets its target without them.
- **Whole-tree checkout across a file-to-directory change**, such as `data` becoming `data/part.csv`, is refused. Export the files you need with `--output`.
