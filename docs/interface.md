# The interface

This page is for scripts, programs and AI agents that run dvn. It says what they can rely on, and how to get a part or all of a long answer. The [guide](guide.md) explains what the commands do.

## Rules

1. **Every command answers,** also if there is nothing to say: `clean: 3 files`, `identical: 3 files`, `nothing to remove`.
2. **Counts are exact, and what is left out is said,** with the option that shows it.
3. **The same question gives the same answer,** byte for byte, for any number of threads and any memory limit. In a pipe, the text does not depend on a terminal and has no colours.
4. **stdout is the answer.** Errors and warnings go to stderr, and the exit code says how it went.
5. **Nothing waits for an answer unless you ask for it.** There is no pager. Only `stash -p` and `rebase -i` ask something, and a web server that wants a login makes Git ask for it once. A command waits only while another program uses the same repository. No configuration file changes what a command does. A lock, `dvn.lock`, changes [what the working files are compared with](git.md#the-lock).
6. **What an error suggests can be run as it is written.** If it destroys something, it says so.

## What stays stable

| Part | Promise |
|---|---|
| Commands, options, exit codes, names of errors | Removed or changed only in a major version |
| `--json` | A new version may add fields, types of lines and values such as a new format. Any other change raises `schema`. Ignore what you do not know |
| Stored repositories | A repository that a release of dvn wrote is read by every later release, with every version in it. What a later release adds to the format is named in the file `FORMAT` of the repository, so an older dvn refuses the repository and never misreads it. The [format](../FORMAT.md) says what is added when |
| Text | May get clearer in a minor version, and the [change log](../CHANGELOG.md) says so. It is for reading, not for parsing |

Before 1.0, a minor version may break a promise, but only with an entry in the change log. The [output of every command](../dvn-cli/tests/contract) is kept with the source and compared byte for byte on Windows, Linux and macOS, so nothing changes by accident.

## Comparing IDs

Use `dvn status --lock --exact --exit-code` to check a replication package in a script. A match exits with 0, a difference with 1. The JSON `data` field is the ID in the lock even on a mismatch. Check `same` before relying on it. Through 0.6.1, `--exact` matters inside a repository. Later versions always read the files for `--lock`.

Compare the full `data` from `dvn log --json` for all paths and their contents, or `old_id` and `new_id` from `dvn diff --json` for the contents of one file. A rename changes the data ID even if the file ID stays the same.

Only the optional fixed profile changes after 0.6.1. Its reported IDs now agree with the default profile for the same bytes. Read IDs saved by an older script again before comparing them across profiles. A fixed repository still accepts its original `data:` revisions.

When several commits reachable from `HEAD`, branches, remote-tracking references or tags have the same data, `data:ID` selects the latest by commit time. The greatest commit ID breaks a tie. A stash or reflog entry alone does not make a commit eligible. Use `stash@{N}`, `HEAD@{N}` or the commit ID to select that history explicitly.

If dvn cannot recover the default ID of a [forgotten file](../FORMAT.md#file-and-data-ids), `log --json` gives `"data_profile":"fixed"` beside `data`. In `diff --json` the fields are `old_id_profile` and `new_id_profile`, each for its own side. These fields appear only for the fallback. Compare IDs only within the same profile. For example, a difference between a fixed ID and a default ID tells you nothing about whether the files differ.

## A part, or all of it

A comparison can have millions of changes. The text shows the first ones and says how to go on:

```console
$ dvn diff --limit 1
modified  loans.csv  rows: 1 added, 1 removed, 1 changed; columns: start added; grade removed (72 -> 106 bytes)
  changed in: rate (1)
  line 1 was taken as the column names; values in columns that came or went are not compared
           !                 ---                +++
  #  line  @@   loan  state  grade  rate        start
  1     3  ->     42  NY     B      4.16->9.99  2021-03-01
  change 1 of 3. Next: --changes 2
```

Every change has a number, in the column `#`. It stays the same whatever else is asked for, as long as both versions stay the same.

| Question | Option |
|---|---|
| How much changed, and in which columns? | `--limit 0` |
| The next part | `--changes 101:200`, `--changes 101:` |
| One change with all its columns, nothing shortened | `--changes 257 --full` |
| Only one kind of change | `--only added`, `removed` or `changed` |
| Only rows that changed in a column | `--changed-in rate` |
| Only some columns | `--columns loan,rate` |
| Rows that are in another order | `--key loan,year` |
| Keys that are the same number, written otherwise | `--key loan --key-numbers` |
| A column that has another name now | `--rename rate int_rate` |
| Leave out rounding | `--tolerance 0.001` |
| Another sheet of an Excel workbook | `--sheet Notes` |
| Everything, for a program | `--json > changes.jsonl` |

- **Options combine:** `--changed-in rate --columns loan,rate --limit 20` is a small answer from a large comparison.
- **A filter hides nothing.** The first line counts all changes, whatever the filter.
- **`--key`, `--rename` and `--tolerance` are no filters.** They say what belongs together, so they change the counts and the numbers of the changes. Give the same ones in every call. [What they do](guide.md#rows-in-another-order-new-names-and-rounding)
- **A name with a comma** goes between double quotes in a list, as in CSV: `--columns 'loan,"rate, adjusted"'`. The number of the column works too: `--columns 1,4`.
- **Start with `--limit 0`** if you do not know how much to expect.
- **Each call compares again.** To go through a long list, write it to a file once with `--json` and search that file.
- **Files on the disk can change between two calls.** The parts belong together only if `old_id` and `new_id` are the same in both. Between two commits nothing can change.

`dvn show` has the same options for the rows of one file: `--rows 501:520`, `--limit`, `--columns`, `--sheet` and `--full`. `--table-id` gives no rows but the ID of the whole table, so it goes with none of the options that choose a part. It takes a file on the disk, for which it needs no repository, or a file in a commit: `dvn show HEAD~3:loans.dta`.

In delimited text, `line`, `old_line` and `new_line` give the first physical line of a record. `--rows` selects records that start in that range. A quoted line break stays in the value. The file's `lines` counts physical lines including the header, while `--limit` and `shown` count records. A program reading the next page should take the line number from the row itself.

## JSON

`--json` works with every command. It writes one object to a line, in UTF-8. There is no limit unless you give one, so a program never gets a part without asking for it.

```console
$ dvn diff --json
{"type":"file","path":"loans.csv","change":"modified", ... ,"added":1,"removed":1,"changed":1,"matching":3,"shown":3,"columns":[{"name":"loan","old":0,"new":0,"changed":0},{"name":"state","old":1,"new":1,"changed":0},{"name":"grade","old":2},{"name":"rate","old":3,"new":2,"changed":1},{"name":"start","new":3}],"notes":[ ... ]}
{"type":"row","n":1,"change":"changed","old_line":3,"new_line":3,"differs":[3],"old":["42","NY","B","4.16"],"new":["42","NY","9.99","2021-03-01"]}
{"type":"row","n":2,"change":"removed","old_line":4,"old":["100","TX","C","3.95"]}
{"type":"row","n":3,"change":"added","new_line":4,"new":["55","WA","3.1","2022-05-01"]}
{"type":"end","schema":2,"files":1,"compared":1,"different":true,"complete":true}
```

**The last line has the type `end`.** If it is missing, the answer is not complete: the command failed or was stopped. `schema` is 2. The only command without it is `checkout --output -`, which writes the bytes of the file and nothing else.

### Values

| In the file | In JSON |
|---|---|
| Any value | A string. JSON numbers would damage large integers |
| A missing value | `null`. Special missing values of SAS and Stata keep their names, such as `".a"` |
| A value of delimited text | The characters between the delimiters as they are, with their quotes. An empty one is `""` |
| Bytes that are not UTF-8 | `{"base64":"..."}` |
| A list, structure or map that dvn reads | Compact JSON as text, such as `"[1,null,3]"` |
| A nested value that dvn cannot read | `{"not_read":"nested"}` |

IPAC tables have four aligned header lines for names, types, units and missing values. The reader accepts leading backslash comments and at least two columns. The header and first complete record must fit in 64 KiB. The bars in the header mark spaces between fixed-width ASCII fields. Quotes and bars inside a value are literal. Character and date fields keep their spelling, integers lose padding and real numbers keep their decimal digits. A column's missing marker becomes `null`. Row numbers start at the first data record. A limited preview above 1 GiB can omit the total row count. [Earlier table IDs](../FORMAT.md#table-ids) retain their delimited interpretation when one exists.

Files containing several arrays still have one `file` line. Each reading has a name, `index` and `value`. The index is a string of one-based coordinates separated by commas. For example, `["/run/counts","2,3","17"]` gives the value at row 2, column 3 of a matrix. The first column depends on the file.

| `format` | First column | Example |
|---|---|---|
| `hdf5` | `dataset` | `/run/counts` |
| `netcdf`, `mat` | `variable` | `price` |
| `npz` | `array` | `orders.product` |
| `npy` with records, text or object values | `field` | `product` or `value` |
| `fits` with several images | `image` | `SCI` |
| `fits` with tables or random groups | `array` | `CAT.flux` |
| `npy`, `mrc`, `nifti` with complex or color samples | `component` | `imag` or `blue` |

If dvn skips datasets or extensions, `complete` is `false` and there is no table ID. NetCDF values reflect scale and offset attributes. Fill codes appear as JSON `null`.

### Lines of `diff`

A `file` line comes before the rows of that file. Files that did not change have none.

| Field | Meaning |
|---|---|
| `path`, `old_path` | The file. `old_path` is there only if two files with their own names were compared |
| `change` | `added`, `removed` or `modified` |
| `old_id`, `new_id` | What the contents are. Use them only to see whether contents are equal |
| `old_id_profile`, `new_id_profile` | `fixed` if that side has only its [fixed ID](#comparing-ids), omitted otherwise |
| `old_bytes`, `new_bytes` | Sizes |
| `format` | `csv`, `tsv`, `text`, `ipac`, `sas`, `xpt`, `stata`, `rds`, `spss`, `feather`, `parquet`, `xlsx`, `xlsb`, `xls`, `npy`, `fits`, `nifti`, `mrc`, `hdf5`, `netcdf`, or `null` if dvn does not know it |
| `compared` | `rows`, `columns` or `bytes` if rows could not be compared, or `none` if there is only one version. A note gives the reason |
| `old_rows`, `new_rows` | Rows in the table, or `null` where dvn did not count them, as in text |
| `added`, `removed`, `changed` | All changed rows, whatever the options, or `null` if rows were not compared |
| `matching`, `shown` | Changes that the filters let through, and how many of them follow |
| `columns` | The columns of the rows below. `name` is `null` if the column has none, and `type` is there if the format has types. `old` and `new` are places in the lists of values, counted from 0, and are missing if that version has no such column. `moved` is `true` if it stands among other columns than before. `changed` counts the rows that changed in it. `old_name` is there if `--rename` paired it with a column of another name. With `--tolerance`, `within` counts the values that are equal only because of it, and `largest` is the largest difference between two numbers, also of those that count as changed |
| `notes` | Sentences for people |

A `row` line is one change:

| Field | Meaning |
|---|---|
| `n` | Its number, for `--changes` |
| `change` | `added`, `removed` or `changed` |
| `old_line`, `new_line` | Its line, counted from 1, in text. In other tables they are `old_row` and `new_row` |
| `old`, `new` | All values in each version, in the order of that version |
| `differs` | Places in `columns` where the row changed |
| `irregular` | `true` if a line does not have as many values as there are columns |
| `line_break` | The old and the new end of the line, if they differ |

These rows are exact. Take the rows of the old version, remove and add what they say, and you have the rows of the new version. With `--key`, their order is not told, and with `--tolerance`, rows that differ by less are left out: a note says so in both cases.

`end` counts the `files` that differ and those that were `compared`. `different` says whether anything differs. `complete` is `false` if a filter or a limit left something out.

`complete` describes the output. It can be `true` even when dvn cannot read a column. For example, a Stata file can hold binary data in a long string. Check the file's `compared` and `notes` before relying on row counts. To catch any change to the bytes, use `different` or `--exit-code`.

With `--stat`, `--regions` or `--bytes` there are no rows, and the `file` line has these fields instead:

| Option | Fields |
|---|---|
| All three | `aligned_reused_bytes`, `old_unmatched_bytes`, `new_unmatched_bytes`, `objects_absent_from_old`, and in a repository `repository_misses` |
| `--regions` | `regions`, `regions_truncated` |
| `--bytes` | `positional_bytes_changed`, `positional_ranges`, `positional_ranges_truncated`, `edited_old_bytes`, `edited_new_bytes`, `byte_edits`, `byte_edits_truncated` |

A range is `[first, end]`, counted from 0, without the byte at `end`.

### Lines of the other commands

| Command | Lines | Fields of `end` |
|---|---|---|
| `show REV` | The `commit` of `log` for that revision, then the lines of `diff` between the commit before it and this one, or between no files and the first commit | That of `diff` |
| `show` | One `file` with `path`, `format`, `bytes`, `lines` or `rows`, `columns` and `notes`. Rows that SAS marks as deleted are left out. Where dvn cannot tell which they are, as in a compressed SAS file, they are shown like the others, and the `notes` say so. A `row` for each row with `line` or `row`, and `values`. With `--table-id` no `row` but one `table_id` with `id`, and `complete` is `true` | `shown`, `complete` |
| `status` | A `file` with `path` and `state` for every tracked file: `unchanged`, `added`, `modified`, `removed` or `missing`. That is the working file against the last commit. Without a lock the file also has `staged` if the next commit changes it (`added`, `modified` or `removed`) and `unstaged` if the working file is not what is staged (`modified`, `missing`, or `added` for a file that is tracked with nothing staged), and an `untracked` line with `path` follows for each file that is not tracked and that no `.dvnignore` leaves out. A folder without tracked files is one line, with `/` at its end. While a merge is open, an `unmerged` line with `path` and `how` for every file that both sides changed and that is not settled: such a file has neither `staged` nor `unstaged` | `files`, `pending` (files with something staged, not staged or unmerged), `clean`. While a merge is open `merging`, the commit that is merged, and `unmerged`, and `clean` is `false`. Without a lock also `staged`, `unstaged` and `untracked`, which are counts, `branch` if `HEAD` names one, and `head`, the commit, if there is one. While a cherry-pick or a rebase is open `sequence`, which is `cherry-pick` or `rebase`, `applied` and `left`, the numbers of its commits that are done and to come, and `stopped` with the commit if it stopped at one |
| `add` | Without a lock: a `file` with `path` and `state` for every file whose staged content changed: `added`, `modified` or `removed` | `staged`, `unchanged`, `skipped`, `stored_bytes`, and `settled` with the number of unmerged files that it settled, if any |
| `add` with a lock, `rm` | A `file` with `path` and `tracked`, which is `true` or `false` now, for every file that it concerns | `files`, `already_tracked`, `skipped` |
| `restore --staged`, `reset -- PATH` | A `file` with `path` and `state` for every file that changed in the index: `added`, `modified` or `removed` | `changed` |
| `reset` | A `file` with `path` and `state` for every file that `--hard` changed on the disk | `branch` and `head` if there are any, and `left` as for `switch` |
| `merge`, `merge --abort` | A `file` with `path` and `state` for every file that changed on the disk, and an `unmerged` line with `path` and `how` for every file that both sides changed: `both-modified`, `both-added`, `deleted-by-us` or `deleted-by-them` | `merge`: `up-to-date`, `forward`, `merged`, `conflicts` or `aborted`. `branch` and `head` if there are any, `from` with the commit that was merged, `commit` with the new commit if one was made, `files` and `unmerged`. With `conflicts` the exit code is 1 |
| `merge --continue` | As for `commit` | |
| `cherry-pick`, `rebase`, and each with `--continue`, `--skip` or `--abort` | An `applied` line for each commit, in order, with `from`, `subject` and `commit`: the new commit, or `null` if nothing of it was left to apply. An `unmerged` line as for `merge` for every file that both sides changed | `cherry_pick` or `rebase`: `done`, `stopped`, `up-to-date`, `forward` or `aborted`, or `paused` where `rebase -i` waits after a commit as its list says. `branch` and `head` if there are any, `left` with the number of commits that are still to come, and when it stopped: `stopped` with the commit, and `unmerged` |
| `stash`, `stash push`, `apply`, `pop`, `drop`, `clear`, `branch` | A `file` with `path` and `state` for every file that changed on the disk | `stash`: `saved`, `nothing`, `applied`, `popped` or `dropped`. `n`, `commit` and `message` of the entry if it is one, `files`, and `dropped` with the number of entries that are gone |
| `stash list` | A `stash` line for each entry, the newest first, with `n`, `commit`, `time` and `message` | `stashes` |
| `stash show` | As for `show REV` | |
| `reflog [BRANCH]` | A `reflog` line for each entry, the newest first, with `n`, `commit` and `from` (each `null` where there was no commit), `time`, `what`, and `gone` set if the commit is not in the repository any more | `entries` |
| `reflog expire` | | `expired`: the entries that went, of `HEAD` and of every branch |
| `init` | | `path`, and `bare` if it is |
| `clone` | A `branch` for every branch of the source, as for `fetch`, and a `tag` for each tag | `path`, `bare`, `remote`, `address`, `branch` and `head` (each `null` if there is none), `files`, and what was copied: `commits`, `chunks`, `bytes`, `forgotten`, `kept_out` |
| `fetch` | A `branch` with `name` (`REMOTE/BRANCH`), `old`, `new` and `change` for every branch of the remote that is new here, moved or gone: `new`, `forward`, `forced` or `deleted`. A `tag` with `name` for each tag that came. With `--all`, the lines and an `end` for each remote | `remote`, `address`, `branches`, `tags`, and what was copied: `commits`, `chunks`, `bytes` as they are stored, `forgotten` (files whose content the remote has forgotten, and this repository now too) and `kept_out` (files whose content this repository has forgotten, and that did not come back) |
| `pull` | On a fast-forward or an up-to-date branch, the lines of `fetch` and `merge`. Divergence gives `not-fast-forward` after fetching | Those of `merge`, then `remote`, `upstream` (`REMOTE/BRANCH`) and what was copied |
| `pull --rebase` | The lines of `fetch`, then those of `rebase` | Those of `rebase` |
| `push --all` | A `pushed` line for each branch, with `branch` and `change` | `remote` and `branches` |
| `push` | A `tag` with `name` for each tag that was sent | `remote`, `address`, `branch`, `old` and `new` (the commit of the branch there before and now, or `null`), `change` (`new`, `forward`, `forced`, `same` or `deleted`), `tags`, `follows` (whether the branch follows the one there since this push), and what was copied, as for `fetch`, counted in the other repository |
| `remote` | A `remote` with `name` and `address` for each | `remotes` |
| `remote get-url` | | `name` and `address` |
| `update-server-info` | | `done` (`updated`) and `tags`, the number of tags in `info/tags` |
| `remote add`, `remove`, `rename`, `set-url` | | `done` (`added`, `removed`, `renamed` or `changed`), `name`, `address` if it has one, and `old` after a rename |
| `config KEY`, `config KEY VALUE`, `config --unset KEY` | | `key` and `value`, which is `null` if it is not set. Asking for a setting that is not set ends with exit code 1 |
| `config --list` | A `config` with `key` and `value` for each setting | `settings` |
| `commit` | One `commit` with `id`, `new`, `added`, `modified`, `removed`, `tracked_bytes`, `stored_bytes`, `reused_bytes` and `repeated_bytes`. Without a lock also `branch`, the name of the current branch or `null` on no branch. `new` is `false` if nothing had changed. After `--amend` also `amended`, the commit that was replaced. A commit of what is staged reads no file: its `stored_bytes` are 0, as `add` stored them. After `commit -- PATH`, `tracked_bytes` and `reused_bytes` are about these files only | |
| `log` | A `commit` with `id`, `parent`, and for a merge `merged`, the list of the commits that it brought into the line of `parent`, then `time`, `added`, `modified`, `removed` and `message`, the newest first, and `data`, the ID of its files alone. For an [older fixed ID](#comparing-ids) also `data_profile`. If the commit says them: `author` and `email` for who made it, and `code` for the ID of the Git commit that was checked out then. `branches` with the branches at the commit, and `head`, which is `true` at the commit of `HEAD`: both are left out where there is nothing to say, and with `dvn.lock` | `commits`, `shown`, `complete` |
| `symbolic-ref HEAD` | | `branch`, the short name even without `--short`. On no branch, `-q` gives `null` and exit code 1, otherwise the command fails with `detached-head` |
| `branch` | A `branch` with `name`, `commit`, `time`, `message` and `current` for every branch, or for the one that was made, renamed or deleted. `commit` is `null`, and `time` and `message` are left out, for a branch without commits | `branches`, `head` (the branch of `HEAD`, or `null`) and `commit` (the commit of `HEAD`, or `null`). After a change `done`: `created`, `renamed` or `deleted`. After `-u` and `--unset-upstream` only `done` (`follows`), `branch` and `upstream` (`REMOTE/BRANCH` or `null`) |
| `switch`, `checkout NAME`, `checkout REV`, `checkout -b` | A `file` with `path` and `state` for every file that changed on the disk | `branch` (or `null` on no branch), `commit`, `created`, `files`, and `left`: the commit where `HEAD` was if no branch and no tag leads to it any more, or `null` |
| `checkout REV -- PATH`, `restore`, `revert` | A `file` with `path` and `state` for every file that changed on the disk | `from`, `commit` (the new one, or `null`), `files`. After a revert of a commit that is not the latest also `undone`, the commit that was undone: `from` is the commit before it, and only the files that it changed are from there |
| `checkout --output` | | `path`, `bytes` |
| `checkout --into` | | `path`, which is the folder, `files`, `bytes` |
| `fsck` | A `damaged` line with `path` and `commit` for every version of a file that cannot be read | `sound`, `damaged`. If all is well also `commits`, `file_versions`, `chunks` and `forgotten`, the versions that `forget` took out, otherwise `unreadable_commits` and `unreadable_from` |
| `gc` | | `dry_run`, `files`, `bytes`, `packed_bytes`, `fewer_packs`, and `held_commits` if the reflog keeps commits that no name leads to |
| `forget` | A `file` with `path`, `versions` and `bytes` for every file that loses versions. A `stays` line pairs `path` with `content_of`, the path at HEAD, `BRANCH:PATH`, `staged PATH` or `dvn.lock` that keeps an older version. A `stashed` line lists stash revisions that lose the content of `path` in `by`. A `named` line lists Git branches or tags that name it in their lock | `forgotten`, which is `false` without `--force`, `versions`, `bytes`, `also` with other files that held the same content, and `freed` |
| `recover` | | `checkout`: `nothing`, `undone` or `finished` |
| `status --lock` | A `file` with `path`, `state` and `held` for every file of the lock and every tracked file. The state is `same`, `other`, `changed` or `missing`, and without a repository `same`, `different` or `missing`. `held` says whether a commit here has the content that the lock names. `same_table` is `true` if a file with other content holds the same table as the lock names, `false` if it holds another, and `null` if the file is the same or missing or the lock has no [table ID](#the-table-id) for it | `files`, `different`, `same`, and `data`, the data ID of the files that the lock names |
| `checkout --lock` | As for `checkout` | The same. `from` is `dvn.lock` |
| `tag` | A `tag` with `name`, `commit`, `time` and `message` for every tag, or for the one that was set or deleted | `tags`, or `deleted` |
| `git on`, `git off` | A `file` with `path` and `state` for the lock, `.gitignore`, `.gitattributes` and each hook, and a `setting` with `name` and `state` for each setting of the clone. The state is `written`, `removed`, `unchanged` or `kept`. What is kept belongs to somebody else, and `add` or `remove` is the line to change in it | `on`, `changed`. For `on` also `ignored`, `tracked_by_git`, `in_git_history`, `next`, `taken` with the files that were what the lock names and are in the history since, and `initialised` with the folder if a repository of dvn was started |

The `end` of `status` also has `upstream` (`REMOTE/BRANCH`), `ahead` and `behind` if the branch follows a branch of a remote and that branch was seen by a fetch or a push: the commits that only this branch has, and those that only the other had then. In a bare repository, a command that needs working files ends with `bare-repository`.

`log --graph` and `--oneline` affect terminal output only. With `--json`, the order, limits and records are unchanged. Use `parent` followed by the IDs in `merged` for the parents of a commit. A parent can be outside the requested range or missing from a filtered log.

`log --key loan=2 --columns rate -- loans.csv` adds `observation` to each matching `commit`. It contains `path`, `key` (here `{"loan":"2"}`), `old` and `new`. Each side is an object keyed by column name or the requested number, with the values as in `show` but without CSV quoting. A missing value is `null` within that object. An absent row makes the whole side `null`. A merge that takes the selected values from one parent leaves that change with the original commit. The file counts still describe the whole commit. The `end` counts matching commits before and after the limit.

With a lock, some answers have more:

- `status --exit-code` implies `--lock`. With `git:REV`, `status` reads the committed lock and uses the same answer as a reader without a repository. It checks only those paths and reports `held` as false without consulting local history.
- With `dvn.lock`, `push` gives the data ID as `data` in `end`. A `fetch` includes `data` when the lock names a commit in the fetched history. The [branch names and commit IDs](protocol.md#the-files-of-a-git-commit) have their usual meanings.

- `commit` has `lock_written` if the lock changed, and `log` has `tags` in a commit that has some. In a Git repository, `log` lists the branches and tags in `git` on the data commit identified by each lock. A merge uses its Git commit to distinguish it from a parent with the same files. Older locks without commit IDs are matched by their files. An explicit `log git:REV` requires a known data commit.
- `add` and `commit` begin with an `ignored` line with `path` for each file that is new in `.gitignore`.
- `commit` and `revert` have a `staged` line with `path` for each file that they added to the index of Git: `dvn.lock`, and `.gitignore` if only lines of dvn were new in it. It comes before `end`.
- `add` begins with a `skipped` line with `path` and `reason` for each file in a folder that belongs to Git, and with a `tracked_by_git` line for each file you named that Git tracks as well.
- In `diff`, a `file` whose content is not here has `not_held`, which is `old`, `new` or `both`, and no rows. That is also how a version shows that `forget` took out.

### The table ID

```console
$ dvn show loans.dta --table-id --json
{"type":"file","path":"loans.dta","format":"stata","bytes":3207,"rows":4,"columns":[{"name":"loan","type":"number"},{"name":"firm","type":"text"},{"name":"rate","type":"number"},{"name":"year","type":"number"}],"notes":[]}
{"type":"table_id","id":"t1:54bf7d41a4aba0dfee652525e5085ae8a956cc0022088d4ecf41da9252683062"}
{"type":"end","schema":2,"shown":0,"complete":true}
```

The ID is of the names of the columns and of every value, and of nothing else. Two tables with the same ID are the same, whatever the format of their files and the order of their rows and columns. Two IDs that differ say less: the data differs, or a format wrote a value in another way. A text file is read as text, so its `6.0` is not the `6` of a file that holds numbers. The part before the colon names the definition in [FORMAT.md](../FORMAT.md#table-ids). Compare IDs only as whole strings, and treat IDs of two definitions as not comparable.

A file that is no table, or a table with a value that dvn does not read, has no ID: the error is `no-table-id`, and nothing is written to stdout. The ID is experimental until a release says otherwise. `t1` itself does not change.

## Errors

```console
$ dvn checkout HEAD~1 -- .
error[pending-changes]: loans.csv has changes that are not committed
  keep them:    dvn commit -a -m "..."
  destroy them: dvn checkout --force HEAD~1 -- loans.csv
```

With `--json`, the same is one line on stderr:

```json
{"type":"error","error":"pending-changes","message":"loans.csv has changes that are not committed","path":"loans.csv","next":[{"purpose":"keep them","command":"dvn commit -a -m \"...\""},{"purpose":"destroy them","command":"dvn checkout --force HEAD~1 -- loans.csv"}],"exit":3}
```

On no branch, `commit` warns with `detached-head`. When `commit -a` finds no changes and there are untracked files, it warns with `untracked-files`. These warnings apply when dvn keeps the branches.

A warning has the type `warning` and no `exit`, and the command does its work. `history-at-risk` comes from `init` in a linked working tree of Git, which `git worktree remove` deletes with its history. `synced-folder` comes from `init` in a folder that Dropbox, OneDrive, iCloud Drive, Google Drive, Box, Nextcloud, ownCloud or Syncthing copies to other computers, going by the names of the folders above it and by what those services keep there. `not-staged` comes from `commit` and `revert` if Git did not take the lock into its index. Names in suggested commands are quoted so that PowerShell and `sh` both read them as they are.

| Exit code | Meaning | Names |
|---|---|---|
| 0 | Done | |
| 1 | Something differs with `diff --exit-code` or `status --exit-code`. Or `merge`, `pull --rebase`, `cherry-pick` or `rebase` stopped at files that both sides changed. An empty cherry-pick also stops with code 1 and no unmerged paths. The answer is on stdout as after a success, and the merge is open. Or `config KEY` asked for a setting that is not set. Or `symbolic-ref -q HEAD` found no branch | |
| 2 | Wrong usage | `usage`, `not-a-repository`, `unknown-revision`, `no-cherry-pick`, `no-rebase`, `unknown-path`, `unknown-column`, `unknown-sheet`, `no-workbook`, `no-table-id`, `unsupported-path`, `not-a-file`, `bad-lock`, `no-lock`, `not-held`, `forgotten`, `bad-name`, `follows-git`, `nothing-to-undo`, `ignored`, `no-merge`, `bare-repository`, `other-format`, `no-upstream`, `unknown-remote`, `unknown-key` |
| 3 | A conflict with what is on the disk | `conflict`, `pending-changes`, `destination-exists`, `file-not-found`, `file-changed-during-read`, `recovery-blocked`, `repository-busy`, `detached-head`, `nothing-staged`, `cherry-pick-in-progress`, `rebase-in-progress`, `tag-exists`, `unprotected-corrections`, `behind-lock`, `branch-exists`, `name-taken`, `branch-in-use`, `not-merged`, `unmerged`, `merge-in-progress`, `not-fast-forward`, `remote-changed`, `unrelated-histories`, `remote-exists` |
| 4 | Stored data is damaged | `damaged-data` |
| 5 | Input, output, or not supported | `input-output`, `permission-denied`, `no-space`, `cancelled`, `unsupported`, `newer-repository`, `git-not-found`, `git-failed`, `ssh-not-found`, `remote-failed`, `read-only`, `login-required`, `login-refused` |

With a remote on another machine, an error that the dvn there met has the name and the exit code that it has there, and its message starts with `the other repository says:`. `read-only` means that the other machine lets this login fetch and not push, or that the remote is a web address at which no dvn is started, or one that takes a push only from a login. A push over HTTP returns `remote-changed` if the branch or a tag being updated by force differs from both its advertised and requested values. This includes names that appeared or disappeared during the push. The receiver leaves all requested references unchanged. A complete chunk batch may still be available for retry. `login-required` means that a web server answered 401 and dvn got no login to send: Git is not installed, Git has none for that host, or the address is `http` and not `https`. `login-refused` means that the server answered 401 to the login that Git gave. `remote-failed` means that the connection ended or that the other end does not answer as dvn; what `ssh` itself printed is on the error output before it. For a web address it means that the server was not reached, did not answer as asked, gives the repository to nobody, or lacks a file that the repository names. [protocol.md](protocol.md) describes the exchange, which is a promise like this interface.

`push --all` resolves one remote and publishes one branch at a time. It reports `unknown-remote` for an unknown remote, `unknown-revision` for no committed branches and `usage` if combined with `--tags`. On failure the error keeps its name and exit code. Its message lists any branches completed before the failure. Their updates remain in place.

Act on the name. It says more than the code, and for `file-not-found`, `not-a-file` and `unsupported-path` the code depends on where dvn noticed it. `cancelled` comes only from the library. `repository-busy` comes from `clone`, `fetch`, `pull` and `push` if another program holds the other repository for more than 30 seconds, and from the library when its lock wait expires. A command can also return `repository-busy` if the lock, HEAD or a pending tag update changed under it. [Check recovery and history](guide.md#publication-and-recovery) before retrying. If a reader such as `head` closes the pipe early, dvn stops and exits with 0.

## From a program in Rust

`dvn-core` is the library under the command. It gives the same answers as data: counts, columns and rows come one after another through a function of yours, and the lines of `--json` are written from the same types. A program can follow slow work and stop it, limit how long it waits for a busy repository, and keep the history outside the working folder.

It is not on crates.io. Take it from this repository with a tag, and read its documentation with `cargo doc --open -p dvn-core`:

```toml
dvn-core = { git = "https://github.com/mgao6767/dvn", tag = "v0.8.0" }
```

Before 1.0, a minor version may change the library, and the change log says so.
