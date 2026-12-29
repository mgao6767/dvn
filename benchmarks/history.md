# Looking up one value in a shared history

These measurements compare local release builds based on `v0.8.0`
(`c1632ec5`). They ran on 29 December 2026 on a Core i5-13600K,
Windows build 26300 and local NTFS.
The measurements include process startup. The operating system cache
was left alone. All files were generated.

## Which revisions changed total assets?

```sh
dvn log --key gvkey=001004,fyear=2020 --columns at -- funda.dta
```

[The benchmark](../scripts/observation-bench.py) records the expected
changes as it writes the table. It checks commit IDs and order, old and
new values, JSON counts and text output in both the original repository
and a fresh clone. The eight changes include a correction followed by a
reversal, removal and reinsertion, a change inherited from a second parent
and a value set by the merge itself. The last value equals the first.
Moving rows and changing another year add no entries. A duplicate at the
end of the file must give `duplicate-key`. The clone also has to restore
the same bytes.

The timed histories have three columns and ten fiscal years per firm.
Sparse edits change one other row at each revision. Rewrites change the
assets of all other rows. Both occasionally correct the selected value
and reverse the correction.

### Rejecting different prefixes

For these row queries the two builds differ only in [text matching](../dvn-core/src/table/lookup/key.rs).
Before, each comparison looked for the end of the padded text. After,
a different prefix rules out the row immediately. A matching prefix
still needs the full comparison. The scan continues after a match to
rule out a duplicate. There is no persistent index.

The script times JSON output for each build after the final commit, with
the earlier build first. It checks text output separately with `-n` so a
history with over 20 changes is checked in full. The next five runs alternate which build starts. All times
are milliseconds. The ranges cover the five repeated queries.

| Rows | Commits | Edits | First, before / after | Median before (range) | Median after (range) |
|---:|---:|---|---:|---:|---:|
| 100,000 | 16 | Sparse | 71 / 63 | 69.1 (68.7–69.2) | 64.0 (63.2–64.1) |
| 100,000 | 16 | Rewrite | 96 / 103 | 100.5 (99.1–107.0) | 96.9 (92.1–98.3) |
| 100,000 | 32 | Sparse | 135 / 126 | 135.7 (129.1–137.7) | 124.2 (119.2–128.0) |
| 100,000 | 32 | Rewrite | 187 / 183 | 181.3 (179.4–182.2) | 172.0 (169.1–173.7) |
| 100,000 | 100 | Sparse | 391 / 356 | 386.5 (381.9–388.5) | 355.7 (354.7–359.4) |
| 100,000 | 100 | Rewrite | 537 / 499 | 542.6 (538.7–558.1) | 509.9 (502.6–534.8) |
| 1,000,000 | 16 | Sparse | 319 / 260 | 317.7 (310.7–320.1) | 264.6 (260.0–267.9) |
| 1,000,000 | 16 | Rewrite | 577 / 534 | 607.6 (601.7–615.5) | 551.0 (544.6–554.6) |

The script samples the process every two milliseconds. On Windows
the read count in bytes includes cached reads. Peak memory is the
process working set. Both are medians for the five repeated queries
with the later build. Saving includes `add` and `commit`, excluding
generation of the Stata file. Repository size sums file lengths under
`.dvn` before cleanup.

| Rows | Commits | Edits | Read, MiB | Peak, MiB | Median save, ms | Repository, MiB |
|---:|---:|---|---:|---:|---:|---:|
| 100,000 | 16 | Sparse | 1.70 | 13.8 | 117 | 0.08 |
| 100,000 | 16 | Rewrite | 1.18 | 18.5 | 137 | 0.17 |
| 100,000 | 32 | Sparse | 3.40 | 13.9 | 117 | 0.10 |
| 100,000 | 32 | Rewrite | 2.36 | 18.8 | 138 | 0.30 |
| 100,000 | 100 | Sparse | 10.63 | 14.2 | 88 | 0.18 |
| 100,000 | 100 | Rewrite | 7.85 | 19.9 | 111 | 1.19 |
| 1,000,000 | 16 | Sparse | 11.69 | 16.4 | 124 | 0.73 |
| 1,000,000 | 16 | Rewrite | 13.03 | 33.2 | 191 | 1.97 |

At 100,000 rows, doubling history depth roughly doubled the bytes read.
Rejecting different identifiers saves work within a scan. It leaves the
number of scans unchanged.

Run from the repository root with numpy, pandas and psutil installed.
Supply the same executable twice to check one build. For the comparison,
build with `cargo build --release --locked -p dvn-cli` before and after
the text comparison change in `Field::fixed`. Keep both executables.

```sh
python scripts/observation-bench.py BEFORE AFTER 100000 16 5
python scripts/observation-bench.py BEFORE AFTER 100000 32 5
python scripts/observation-bench.py BEFORE AFTER 100000 100 5
python scripts/observation-bench.py BEFORE AFTER 1000000 16 5
```

### Reusing unchanged blocks

Both builds in this comparison reject different prefixes. The baseline
scans every row of each changed file. The later build remembers which
blocks contained the key, including confirmed misses, for this invocation
only. To reproduce the baseline with the current source, use the default
`Rows::locate` implementation for `Version` in
[version.rs](../dvn-core/src/table/diff/version.rs) and build in release mode.
Restore the specialised method and build again for the second executable.

```sh
python scripts/observation-bench.py BEFORE AFTER 100000 100 5
python scripts/observation-bench.py BEFORE AFTER 1000000 16 5
python scripts/observation-bench.py BEFORE AFTER 3000000 24 5
```

The [lookup](../dvn-core/src/table/lookup/blocks.rs) groups complete rows
by stored chunk ID, length, row offset and count. A row across a boundary
depends on both chunks. In this first implementation, a change of layout
cleared the saved answers. Each occurrence of a match counts, even
if the same chunk occurs twice in one file. The requested values come
from the current revision. The cache stops growing at its budget. It
adds no files or writes to recover.

In the [reader tests](../dvn-core/src/table/diff/tests/keys.rs), changing one
aligned chunk rereads 100 of 1,000 bytes. With the rows offset by five
bytes, changing one interior chunk rereads 110 bytes including the two
boundary rows. Repeating a chunk containing the key gives `duplicate-key`
without another row scan.

Times in milliseconds use the same first run and five repeats as above.

| Rows | Commits | Edits | First, before / after | Median before (range) | Median after (range) |
|---:|---:|---|---:|---:|---:|
| 100,000 | 100 | Sparse | 352 / 230 | 347.1 (343.2–356.6) | 232.8 (225.7–238.8) |
| 100,000 | 100 | Rewrite | 488 / 474 | 481.2 (475.9–500.6) | 476.3 (464.0–486.6) |
| 1,000,000 | 16 | Sparse | 263 / 61 | 259.0 (258.6–261.9) | 59.2 (58.9–61.5) |
| 1,000,000 | 16 | Rewrite | 525 / 524 | 525.9 (524.1–531.1) | 527.1 (524.9–571.3) |
| 3,000,000 | 24 | Sparse | 1038 / 106 | 1040.5 (1036.0–1042.0) | 106.4 (104.3–108.4) |
| 3,000,000 | 24 | Rewrite | 2164 / 2212 | 2345.9 (2177.1–2396.3) | 2324.0 (2182.9–2390.0) |

Reads and peak working set are medians of the five repeats. Save times
and repository sizes are for the later build, which wrote both histories.

| Rows | Commits | Edits | Read, MiB before / after | Peak, MiB before / after | Median save, ms | Repository, MiB |
|---:|---:|---|---:|---:|---:|---:|
| 100,000 | 100 | Sparse | 10.63 / 6.49 | 14.17 / 13.53 | 129.3 | 0.18 |
| 100,000 | 100 | Rewrite | 7.85 / 7.85 | 20.18 / 20.18 | 144.8 | 1.19 |
| 1,000,000 | 16 | Sparse | 11.69 / 1.59 | 16.42 / 15.80 | 132.3 | 0.73 |
| 1,000,000 | 16 | Rewrite | 13.03 / 13.03 | 33.20 / 33.38 | 190.0 | 1.97 |
| 3,000,000 | 24 | Sparse | 55.32 / 3.88 | 16.66 / 16.13 | 140.3 | 2.38 |
| 3,000,000 | 24 | Rewrite | 56.99 / 56.96 | 38.93 / 39.87 | 267.0 | 9.19 |

The sparse case edits the first two rows. At three million rows the
median lookup took about a tenth as long. Rewrites left little to reuse
and their time ranges overlap. These measurements cover Stata files
with contiguous rows.

### Moving rows and changing column order

In `mixed`, each revision edits a different row. Every four revisions
the script inserts a row, rotates the table and deletes the inserted
row. In `layout` it also moves `at` between the first and last columns
at every revision. Queries use `--memory 32MiB`. The expected values
follow the key through every move. After timing, the script adds a
duplicate at each end in separate commits. It restores a unique key
after each one. Even with `-n 1`, the lookup must identify the commit
that contained the duplicate.

```sh
python scripts/observation-bench.py BEFORE AFTER 1000000 24 5 mixed
python scripts/observation-bench.py BEFORE AFTER 1000000 24 5 layout
python scripts/observation-bench.py BEFORE AFTER 3000000 100 3 mixed
python scripts/observation-bench.py BEFORE AFTER 3000000 100 3 layout
```

The previous build kept one layout. The current build can remember
several within the same budget. A short number identifies the layout
of the key columns. Another identifies the block in which a crossing
row starts, so several continuations can share its description.
The full scan uses the default `Rows::locate` as above.

For this comparison all three builds took turns querying the same
stored histories. The times below are medians after one warm-up per
build, with five repeats at one million rows and three at three
million. All three returned the same seven and 26 changes respectively,
including the commit IDs and old and new values.

| Rows | Commits | Edits | Full scan, ms | Previous, ms | Current, ms | Read, MiB previous / current | Peak, MiB previous / current |
|---:|---:|---|---:|---:|---:|---:|---:|
| 1,000,000 | 24 | Mixed | 526.0 | 210.0 | 210.5 | 7.54 / 7.54 | 22.60 / 22.61 |
| 1,000,000 | 24 | Layout | 735.7 | 747.5 | 367.0 | 23.00 / 11.33 | 23.09 / 23.11 |
| 3,000,000 | 100 | Mixed | 6,091.9 | 822.5 | 816.4 | 37.43 / 37.43 | 23.34 / 23.51 |
| 3,000,000 | 100 | Layout | 8,590.1 | 8,728.2 | 1,470.4 | 350.59 / 60.50 | 28.42 / 24.69 |

With stable columns the times overlap and both caches read the same
amount. With alternating columns the previous build scanned the whole
table each time. Retaining both layouts saved more work as the history
grew. For three million rows the repeated times were 8.68 to 8.73
seconds before and 1.46 to 1.49 seconds after.

In a separate run, counters in the reader measured how often a block
of complete rows avoided a scan. The row count also includes rows
that cross a boundary. The last two columns split the time spent in
the key scan between reading row bytes (including decompression) and
testing the keys. They exclude the history walk, reading headers and
retrieving the selected values. Times are medians of three runs.

| Rows | Commits | Edits | Blocks reused | Rows reused | Read, ms | Match, ms |
|---:|---:|---|---:|---:|---:|---:|
| 1,000,000 | 24 | Mixed | 713 / 804 | 86.38% | 71 | 15 |
| 1,000,000 | 24 | Layout | 619 / 781 | 76.25% | 211 | 26 |
| 3,000,000 | 100 | Mixed | 10,934 / 11,264 | 96.63% | 306 | 45 |
| 3,000,000 | 100 | Layout | 10,527 / 11,165 | 93.50% | 892 | 87 |

A separate scale check used eight Stata revisions of 100 million
rows each, with a numeric firm ID, year and assets. Each revision
rotated the rows by 1,337,111 positions and changed the column order.
The lookup found the five expected changes and skipped 598,908,013
of 800 million row comparisons. Three runs took 4.05 to 4.08 seconds
with a median peak working set of 25.15 MiB. In a fresh clone both
the full scan and the current build identified the right commit for
duplicates at rows 1 and 100,000,000, each followed by a clean version.
The table generator for this check wrote batches of one million rows.
The script above builds the entire table in memory and uses text firm IDs.

### When recent rewrites fill the cache

Each of these two Stata histories has 3.2 million rows, 80 revisions
and 21 changes to the selected value. Both use fixed 256 KiB chunks.
The local edits change one other row per revision, moving the edit
by 104,729 positions. In the second history the newest 40 revisions
rewrite the assets column. A log walks those rewrites first.

```sh
python scripts/observation-bench.py BEFORE AFTER 3200000 80 3 pressure
```

At 32 MiB the previous cache filled during the 36th rewrite it saw.
The remaining space could never hold another block. All 128 million
rows of the older half were scanned again. The [current cache](../dvn-core/src/table/lookup/blocks/cache.rs)
can reclaim space before the next revision. It reused 6,629 of the
6,840 blocks in the older half, skipping 124,051,156 row comparisons.
The local edits alone gave both builds the same 13,429 block hits.
These counts come from separate runs with counters in the reader.

All three release builds took turns querying the same two histories
under `--memory 32MiB`. After one warm-up, the times are medians and
ranges of three runs in milliseconds. Read bytes and peak working set
are medians for the previous and current builds. All three agreed with
the expected commit IDs and values in JSON and text.

| Newest 40 revisions | Full scan, ms | Previous, ms | Current, ms | Read, MiB previous / current | Peak, MiB previous / current |
|---|---:|---:|---:|---:|---:|
| Local edits | 5,329 | 1,436 (1,414–1,458) | 1,435 (1,416–1,455) | 83.61 / 83.61 | 12.98 / 12.91 |
| Rewrites | 6,965 | 6,968 (6,846–6,978) | 4,895 (4,861–4,958) | 359.89 / 231.75 | 21.21 / 21.07 |

Tracking recent use takes space. In the rewrite case the new cache
filled at revision 33 of the walk. The next revision reclaimed entries
unused in the previous two tables. The rewrites themselves still
required full scans. The savings came when the walk reached local edits.

### Follow two columns in Parquet

The [observation benchmark](../scripts/observation-bench.py) also
writes a 19-column Parquet table. In alternating revisions it reverses
the column order, changes row groups from 8,191 to 32,771 rows and
switches from dictionary encoding and version one pages to plain
values and version two pages. The key is a six-digit text ID and a
year. Neither field is unique on its own.

```sh
python scripts/observation-bench.py REFERENCE CURRENT 200000 8 5 parquet
```

The previous build rejected this query. For a working reference,
a local build used the general key comparison on every row, reading
each field by row number. The [column search](../dvn-core/src/table/parquet_rows/key.rs)
reads the first field in windows of 16,384 rows and checks subsequent
fields between the first and last remaining matches. Both builds
agreed on the commits and values in text and JSON. Both identified
the revision with a duplicate at either end of the file.

These are medians of five alternating runs after one warm-up per
build on Windows with `--memory 32MiB`. A Linux test build was
running on the same machine. The speedup came with little change in
reported reads or peak working set. Use the current build for both
arguments to repeat the correctness checks and time a single build.

| Search | Median ms | Range ms | Read MiB | Peak MiB |
|---|---:|---:|---:|---:|
| Row by row | 405 | 389–436 | 8.79 | 20.46 |
| By column | 164 | 158–185 | 8.81 | 20.73 |

### Unchanged key columns in Parquet

Can a history walk recognise unchanged keys without unpacking their
pages? In a local check, PyArrow wrote seven versions of a Snappy
file with 524,288 rows in 16 groups of 32,768. Each group held a
dictionary-encoded firm ID and year, a changing integer column and
four other integer columns. Each version was added to a temporary
repository. The six comparisons covered 96 pairs of row groups.

Both key columns, including the dictionaries, were byte-identical
in every pair. A separate check compared the IDs and lengths of the
stored pieces spanning each key column, with the exact start and end
offsets within those pieces. A change elsewhere in a shared piece
prevents this check from proving that the column stayed the same.

| Edit to the adjacent column | Equal key groups by bytes | By default pieces | By fixed pieces |
|---|---:|---:|---:|
| Change one row and undo the previous edit | 96 | 88 | 88 |
| Add one to every value | 96 | 0 | 0 |

To measure the saving, the [history benchmark](../scripts/observation-bench.py)
writes 16 versions with the same layout. The selected value changes
between 500 and 505, giving seven entries including the first commit.
Each build has 32 MiB. The table gives medians and ranges in milliseconds
for five alternating runs after one warm-up per build. Reads are median
process reads in MiB.

```sh
python scripts/observation-bench.py BEFORE AFTER 524288 16 5 groups
```

| Pieces | Edit | Column search | With group reuse | Reads before | Reads after |
|---|---|---:|---:|---:|---:|
| Default | Local | 400 (391–415) | 94 (92–100) | 87.23 | 23.15 |
| Fixed | Local | 510 (495–513) | 219 (215–235) | 107.94 | 62.52 |
| Default | Rewrite | 602 (598–611) | 599 (592–630) | 131.84 | 131.84 |
| Fixed | Rewrite | 615 (613–629) | 620 (615–646) | 120.06 | 120.06 |

For a rewrite the ranges overlap and reads stayed the same. In a
separate check with 512 groups of 128 rows, six revisions and default
pieces, the medians over seven runs were 74 and 60 ms for local edits,
81 and 81 ms for rewrites. The [reader tests](../dvn-core/src/table/parquet_rows/tests/groups.rs)
also count page reads when a group moves or appears twice.

### Checking the encoded pages after a miss

A separate local build checked a second cache when the stored
pieces differed. It read the dictionary and data pages of every
key column, hashed their encoded bytes with the schema, codec and
row count, and looked up the relative row or absence. Both caches
shared the same allowance. This experiment used the default chunk
profile, a 32 MiB limit and ten revisions per history. PyArrow checked
the unique match in every file. Both builds returned all five changes
in each history. The table shows medians over five alternating runs
after one warm-up per build.

| Edit | Rows per group | Pieces only, ms | Two checks, ms | Reads before, MiB | Reads after, MiB |
|---|---:|---:|---:|---:|---:|
| Local | 32,768 | 88 | 81 | 15.88 | 15.88 |
| Rewrite the adjacent column | 32,768 | 398 | 274 | 79.83 | 79.83 |
| Change the years too | 32,768 | 382 | 380 | 78.79 | 78.79 |
| Rewrite the adjacent column | 128 | 119 | 102 | 13.56 | 13.56 |
| Change the years too | 128 | 120 | 125 | 13.38 | 13.38 |
| Wide second key | 32,768 | 213 | 224 | 69.18 | 90.98 |

The first three histories held 524,288 rows each and the next two
held 65,536. The last history held 262,144 rows. Only the first group
contained the requested firm. The years of other firms were replaced
by random 64-bit integers. The column search could leave
those chunks unopened. The second check read them all, adding
21.80 MiB and taking 219–224 ms against 197–217 ms. The reader
does not probe every encoded column.

### When the first field rules out a group

The [reader](../dvn-core/src/table/parquet_rows/groups.rs) now remembers
which groups the first field alone ruled out. On a manifest miss,
it needs the piece holding the first page header. If that piece
contains the whole first column chunk, dvn checks its encoded bytes
before decoding the pages. Both kinds of entry use the original
memory allowance.

The same six histories above gave the same 30 changes as PyArrow.
These are medians and ranges in milliseconds from seven alternating
runs after one warm-up, with 32 MiB per process. Both builds read
the same number of MiB to two decimal places.

| Edit | Rows per group | Whole key by pieces | With first field reuse | MiB read |
|---|---:|---:|---:|---:|
| Local | 32,768 | 92 (88–113) | 84 (82–101) | 15.88 |
| Rewrite the adjacent column | 32,768 | 406 (378–413) | 282 (276–311) | 79.83 |
| Change the years too | 32,768 | 393 (372–418) | 277 (269–303) | 78.79 |
| Rewrite the adjacent column | 128 | 121 (115–150) | 102 (98–138) | 13.56 |
| Change the years too | 128 | 124 (120–162) | 108 (102–122) | 13.38 |
| Wide second key | 32,768 | 199 (192–215) | 156 (149–178) | 69.18 |

The [benchmark](../scripts/observation-bench.py) checks the unique
match with PyArrow in every revision. The `years` case changes the
year on every row except the first. In `wide-years` those values are
random 64-bit integers. Run with 524,288 rows for the first three
large cases and 262,144 for the wide second key.

```sh
python scripts/observation-bench.py BEFORE AFTER 524288 10 7 groups
```

Four further histories had 262,144 rows each. With unchanged columns
on either side of the firm, median time fell from 243 to 201 ms and
reads from 43.28 to 42.52 MiB. When the firm appeared in every group
or the first key column changed on each revision, ranges overlapped.
Both builds agreed with PyArrow on all 20 changes.

With 1,280 groups of 64 rows, the selected row moved every four
revisions. Over 16 revisions both builds found all seven changes.
Median time fell from 155 ms (152–174) to 103 ms (99–118) over
seven alternating runs. Both read 3.83 MiB. Adding a second match
at either end and committing the unique version again still gave
`duplicate-key` at the correct earlier revision.

### When two fields rule out a group

The last case in the [group benchmark](../scripts/observation-bench.py)
looks up a firm, year and venue. Each of eight groups of 32,768 rows
contained firm `001004`. Only the first group had that firm in 2020.
The third field, venue, changed for every row except the one sought.
Stable integer columns separated the first two key columns from
other edits. The repository used fixed pieces and ten revisions.

```sh
python scripts/observation-bench.py BEFORE AFTER 262144 10 7 groups
```

The search remembers how many leading columns it needed to rule
out every row in the group. For a miss between the first and last
columns, it derives the ID from the manifest again. This keeps
scratch space for the IDs constant without rereading column data.

Both Windows builds found the five changes checked with PyArrow.
With 32 MiB and seven alternating runs after warm-up, the median
fell from 172 ms (168–175) to 150 ms (140–163). Reads fell from
69.12 to 60.59 MiB. Peak memory was about 16 MiB in both builds.

Separately, giving the same firm and year a second venue in the last
group left the result unchanged. Changing just that venue to the
one sought and then undoing the edit gave `duplicate-key` in both
builds at the same commit.

For a control, all 65,536 rows matched the first 15 fields. Only
the last field of 16 could rule out a row. With 64 groups and
eight revisions, both builds returned the same three changes.
Both medians rounded to 94 ms (92–113 before and 93–95 after).

### Two key columns in one piece

The last three cases of the [group benchmark](../scripts/observation-bench.py)
rewrite the amount beside a key of firm and year. Only row zero
matches both fields. Run the same command as above with 262,144
rows, ten revisions and seven repeats. PyArrow checks every revision.
Both builds reported the same five changes in JSON and text.

These Windows medians and ranges exclude one warm-up. The builds
alternated under a 32 MiB budget. Both read the same amount. The
saving comes from skipping Parquet decoding after the first piece
is already in memory.

| Case | Previous ms | Current ms | Read MiB |
|---|---:|---:|---:|
| Firm in every group | 164 (162–169) | 67 (67–69) | 15.21 |
| Firm only in row zero | 72 (72–74) | 67 (64–67) | 15.21 |
| Same, with a wide changing year | 84 (84–97) | 84 (84–84) | 43.91 |

### When a Parquet key spans pieces

**2026-12-29.** With `9cc7bc8` on Windows, run the ten histories
from [the group benchmark](../scripts/observation-bench.py) with
262,144 rows and ten revisions. Each history has eight row groups
per revision. For every file, take each key column from the start
of its dictionary or first data page through its compressed length
in the PyArrow footer. Count pieces using `dvn_core::boundaries`
with the repository's storage profile.

“Across pieces” counts groups where the key occupies more than one
piece. “Beyond first” counts groups where a later key column needs
a piece outside the first column. “Ruled out” counts those where
PyArrow found no matching firm, or no matching firm and year before
the venue column. Counts include groups that a cache could skip.

| History | Across pieces | Beyond first | Ruled out | Process reads, MiB |
|---|---:|---:|---:|---:|
| local | 0 | 0 | 0 | 15.69 |
| rewrite | 0 | 0 | 0 | 48.68 |
| local-fixed | 10 | 0 | 0 | 26.36 |
| rewrite-fixed | 10 | 0 | 0 | 41.24 |
| years | 0 | 0 | 0 | 47.28 |
| wide-years | 66 | 66 | 62 | 69.18 |
| venues-fixed | 80 | 80 | 70 | 60.84 |
| adjacent-fixed | 0 | 0 | 0 | 15.21 |
| absent-fixed | 0 | 0 | 0 | 15.21 |
| wide-fixed | 80 | 80 | 70 | 43.91 |

Reads are the median of five JSON lookups after warm-up with one
thread and 32 MiB, from Windows I/O counters at exit. They cover
the whole command. Text and JSON matched the five expected changes
in each history. These synthetic counts depend on column order,
encoding and group size. The [earlier experiment](#checking-the-encoded-pages-after-a-miss)
found that eagerly reading later columns added 21.80 MiB for a wide
year. Keep the check within a piece the search already needs.

### Intersect matches in a window

**2026-12-29.** Compare `082785f` with the [shared column search](../dvn-core/src/table/lookup/columns.rs).
In a window with 16,384 first-field matches the previous search held
128 KiB of row numbers and 16 KiB of flags. Two bitmaps take 4 KiB
in total. This is scratch space for the intersection alone. The
single-field search still visits the column directly.

Use eight revisions of 524,288 rows, in groups or batches of 32,768.
Write three signed 32-bit columns with PyArrow. Use Snappy, dictionaries
and version two pages for Parquet and LZ4 for Feather. In revision
`i` starting at zero, set `firm` to 7 everywhere (dense), every 4,096
rows (sparse) or only in row zero. Set other firms to `8 + i`. Set
`year` to `1999 - i` except for 2020 in row zero. The amount `at` is
the row number modulo 101 except for row zero, which has 505 in
revision 3 and 500 otherwise.

```sh
dvn --threads 1 --memory 32MiB --json log --key firm=7,year=2020 --columns at -- panel.parquet
```

Repeat with `panel.feather`. PyArrow found exactly one matching row
per revision. Both builds gave the same three changes in text and
byte-identical JSON. These Windows medians and ranges include startup.
Alternate the builds for seven runs after one warm-up each. Leave
the system cache alone. These compressed files have many repeated
values and Parquet groups can reuse earlier answers.

| Format | Firm matches | Previous ms | Current ms |
|---|---|---:|---:|
| Parquet | Dense | 19.70 (19.4–20.5) | 18.17 (18.1–18.3) |
| Parquet | Sparse | 17.31 (16.8–17.7) | 17.35 (16.8–17.6) |
| Parquet | Row zero | 16.22 (15.8–16.4) | 16.16 (15.8–16.5) |
| Feather | Dense | 113.33 (112.3–128.9) | 111.22 (102.8–112.7) |
| Feather | Sparse | 89.47 (87.6–91.8) | 86.05 (85.7–87.4) |
| Feather | Row zero | 75.97 (74.8–77.1) | 73.13 (72.4–74.9) |

On the wider moving-row controls in [the observation benchmark](../scripts/observation-bench.py),
use `200000 8 7 parquet` and `200000 8 7 feather`. The ranges overlapped.
Parquet took 137 and 139 ms and Feather 365 and 362 ms respectively.
Both builds identified the same older duplicate at either end.

### Follow two columns in Feather

The same [benchmark](../scripts/observation-bench.py) can alternate
Feather batch sizes and dictionary encoding. This checks a moved row,
reordered columns and a duplicate at either end of the file.

```sh
python scripts/observation-bench.py BEFORE AFTER 200000 8 5 feather
```

A separate test measured the cost of showing one or all 17 other
columns. It rotated 200,000 rows by 104,729 positions per revision
and reversed the column order every other revision. The eight files
used LZ4 and batches of 8,191 or 16,383 rows. The text ID was
dictionary encoded in three revisions. Each build had to return all
eight changes, including the exact commit IDs and values checked
against PyArrow.

These Windows medians and ranges cover five alternating runs per
build after one warm-up under `--memory 32MiB`. Both builds read
15.14 MiB in each case. Arrow still needs the stored batch. The
[new search](../dvn-core/src/table/feather/key.rs) avoids copying
the other fields into every row. If the last batch may contain the
match, it also decodes the requested fields there.

| Values shown | Previous ms | Current ms | Peak MiB previous / current |
|---|---:|---:|---:|
| One | 485 (464–488) | 345 (331–361) | 24.57 / 23.70 |
| All 17 | 849 (833–853) | 349 (342–365) | 25.64 / 24.93 |

### A match in the last Feather batch

In a separate eight-revision history, a single integer key selected
the last row. Each batch held 16,383 rows with that key and 18
integer values. Changing the projection after the search discarded
the last batch. In the first implementation this raised reads for
one batch from 15.16 to 27.14 MiB and for four from 59.11 to 73.08
MiB. The [reader test](../dvn-core/src/table/feather/key.rs) counts
the bytes requested when showing the matching row.

With that batch kept, both builds read 15.16 MiB for one batch
and 59.11 MiB for four. These are medians and ranges for matches
in five alternating runs. The ranges overlap for a single output
column. For a missing key both builds also read the same amount.

| Batches | Values shown | Previous ms | Current ms |
|---:|---|---:|---:|
| 1 | One | 69 (67–97) | 70 (69–74) |
| 1 | All 18 | 81 (77–87) | 79 (77–95) |
| 4 | One | 156 (153–167) | 163 (152–169) |
| 4 | All 18 | 203 (198–219) | 173 (164–182) |

### A single pass over IPAC records

Each of three revisions held 500,001 records with three fields of
eight characters. The columns were `gvkey` (character), `fyear`
(integer) and `at` (long). Each field was left-aligned with a space
on either side and each line ended in LF. For the first 500,000
records, with `i` starting at zero, the firm was `1005 + i // 10`
padded to six digits, the year was `2020 - i % 10` and the amount
was `i % 7919`. Only the last record matched the query. Its amount
went from 500 to 501 and then 502.

```sh
dvn --memory 32MiB log --key gvkey=001004,fyear=2020 --columns at -- funda.tbl
```

Both builds returned all three changes in text and JSON. Over seven
alternating Windows runs after one warm-up, the median went from
478 ms (472–481) to 257 ms (257–260). Sampled process reads fell
from 4.79 to 2.40 MiB and peak memory from 14.06 to 12.56 MiB.
The [sequential reader](../dvn-core/src/table/ipac/records.rs)
checks each field as it scans the key. Only callers that return
to earlier records need an index of their positions.

### A single pass over delimited rows

In two revisions of `funda.csv`, the header was `gvkey,fyear,at`
followed by four million copies of `8,2,3`, all with LF endings.
The last row, without a line break, changed from `001004,2020,500`
to `001004,2020,501`. Both builds returned the same two changes
in text and JSON.

```sh
dvn --memory 32MiB log --key gvkey=001004,fyear=2020 --columns at -- funda.csv
```

Over seven alternating Windows runs after warm-up, the median
fell from 397 ms (379–401) to 385 ms (372–390). The ranges overlap.
Median peak memory went from 16.15 to 15.84 MiB. The lookup no
longer saves 15,626 seek positions per revision. The
[reader test](../dvn-core/src/table/csv/tests.rs) counts bytes
requested from 100-byte pieces. A 3,613-byte input went from
3,813 bytes requested to 3,613. These counts include requests served
from memory.

### A quote inside a measurement

Five revisions of 300,000 rows held `id,width,item,yr,amount`. The
amount changed in the last row. Each query selected that row by ID
and checked the commit and amount in every entry. These are median
times and ranges in milliseconds over nine alternating runs after
one warm-up per build, with a 32 MiB limit.

| Width as stored | Previous | Current |
|---|---:|---:|
| `6 mm` | 143 (139–165) | 147 (143–176) |
| `"6"", wide"` | 201 (198–209) | 202 (191–223) |
| `a"b,c"d` | 171 (168–184) | 167 (164–182) |
| `6"` | Rejected | 182 (175–210) |

The ranges overlap on all three inputs the old reader accepted.
Counting quotes separately on every quoted row first took 218 ms
against 199 ms on the escaped value. The [splitter](../dvn-core/src/rows/delimited.rs)
now uses the quote state from counting fields and retries only a
row with an unmatched quote and the wrong width.

## Fetch and reflog expiry

The [history benchmark](../scripts/history-bench.py) creates 320 commits,
each with a topic branch. A clone already has all the advertised tips.
Each branch log is 45 days old, between the two default expiry limits.
All entries should survive. The script compares output and diagnostics
between builds and checks every retained log byte for byte.

```sh
python scripts/history-bench.py BEFORE AFTER 10000 320 7
```

Comparing the local build before the changes to fetch and expiry with
the build after both changes, an unchanged local fetch went from 213 to
32 ms and `reflog expire --all` from 6.32 s to 113 ms. These are medians
of seven alternating runs after one warm-up per build. Other tests were
running on the same drive. An earlier run with one changing file and no
fixed file measured 112 to 30 ms for fetch and 3.05 s to 68 ms for
expiry. The HTTP regression test independently checks that an unchanged
fetch needs only the request for the list of refs.

## Initial clones

A separate 10,001-commit history with distinct trees spent most of
its clone time writing small
records. Creating those files concurrently produced overlapping times
with the existing writer, so the order of writes and syncs stays the same.

A separate generated history held 130 commits and one file version.
Of the snapshots, 128 named that version at 8,193 paths each. With
`clone --memory 32MiB` the two earlier runs peaked at 68.7 and 69.4 MiB.
Limiting the queue of pending records by bytes as well as count brought
those peaks to 27.8 and 13.2 MiB. All four runs took 2.86–3.16 seconds,
restored identical files and passed `fsck`. These are Windows working
sets from a local stress test. A single record may exceed the queue
budget, and the process also holds other data. The regression test
`a_record_batch_is_limited_by_bytes_as_well_as_count` checks when the
writer flushes and verifies the bytes of a record larger than the budget.

## Reading history during an interrupted checkout

**2026-12-29.** On Windows the earlier build (`33a8461`) opened
the journal for the Git lock cache, then opened it again for recovery.
The [journal reader](../dvn-core/src/checkout/journal.rs) now gives
[repository open](../dvn-core/src/repo/open.rs) the changes that
recovery verified. A conflict leaves the cache alone.

Both release builds had interruption points enabled. Commit two
versions of `z.csv`, then interrupt checkout of the first version at
`backup-0`. Write an independent edit at the original path. For a
synthetic large [J record](../FORMAT.md), prepend 99,999 additions
named `a/000000.csv` through `a/099998.csv`, update the count and
frame, and renumber both staged files for `z.csv` to 99999.
No files for the earlier paths are needed. Recovery goes backwards
and stops at the conflict. The journal was 5,000,181 bytes.

Time `dvn log --oneline` including startup. After warming each
build once, alternate their order for seven runs each. Check both
commits, the warning, journal bytes, backup and independent edit
after each run. Both builds gave identical output. The control used
the same two commits with no interrupted checkout. The system cache
was left alone. Working set and process reads were sampled every 1 ms.

| Journal | Median ms before (range) | Median ms after (range) | Peak MiB before | Peak MiB after | MiB read before | MiB read after |
|---|---:|---:|---:|---:|---:|---:|
| 100,000 paths | 149.29 (148–153) | 80.08 (78–81) | 53.53 | 41.31 | 9.54 | 4.77 |
| None | 9.55 (9–10) | 9.54 (9–11) | 7.58 | 7.65 | <0.01 | <0.01 |

## Memory during checkout

**2026-12-29.** During cleanup, checkout used to hold its plan
while reading the journal back. It now releases the plan and uses
the paths from the verified journal for the report. The journal
still has to match the published state.

Compare `2f3fb80` and the change on Windows with interruption points
enabled in both release builds. Commit a directory named `data`.
For each integer `i` starting at zero, name one file with six digits,
a hyphen, 110 copies of `x` and `.csv`. Write `key,amount` and a row
with `i` and its remainder modulo 1,000, both lines ending in LF.
Move the directory aside before each run.

```sh
dvn --memory 32MiB --threads 1 --json checkout -f HEAD -- data
```

Check the names, contents, JSON and empty transaction directory
after every run. Finish with `dvn verify`. Alternate the order after
one warm-up per build. These are medians of five runs, including
startup. Read the Windows peak working set and I/O counters from
each process handle after exit. With 2,500 files both builds read
3.31 MiB and wrote 1.15 MiB. There was no clear change in speed.

| Files | Peak MiB before | Peak MiB after | Time before | Time after |
|---:|---:|---:|---:|---:|
| 2,500 | 15.00 | 14.08 | 5.13 s | 5.17 s |
| 5 | 8.84 | 8.80 | 32 ms | 32 ms |

## Resolve an interactive rebase plan

**2026-12-29.** Compare the Windows release built at `e9db956` with
the [rebase planner](../dvn-core/src/sequence/rebase.rs). The previous
lookup formatted every eligible commit ID for each edited line.
The planner now sorts references to the names already shown to the
editor. A binary search and at most two matches settle a prefix.
The order of the instructions still comes from the edited list.

Commit `value.csv` with two lines, `key,value` and `1,0`. In each of
2,048 further commits increment the value by one. Use a local editor
that checks the count of pick lines and appends another copy of the
first one. The last line must be rejected. This measures selection,
the editor and validation without rewriting any commits.

```sh
dvn --json rebase -i HEAD~8
dvn --json rebase -i HEAD~2048
```

Alternate the builds for seven runs after one warm-up each on the
same history. Times include startup. The system cache was left alone.
Both builds gave identical diagnostics and exit code 2. After each
run check the branch listing, status, reflog, HEAD, working file and
empty temporary directory.

| Commits offered | Previous median ms (range) | Current median ms (range) |
|---:|---:|---:|
| 8 | 37 (36–53) | 37 (36–39) |
| 2,048 | 829 (825–833) | 501 (494–521) |

Changing only the first pick to an edit paused with 2,047 steps
remaining. In both builds, abort restored the original working file,
branch and history, and `fsck` passed.

## Skip changes during a rebase

On Windows, compare release builds of `8f18bf6`, the same build
walking the plan by position and one that also keeps the current
tree across consecutive skips. Start with the same `value.csv` as
above. Alternate its value between 1 and 0 in 8,192 more commits.
Keep only the even-numbered picks in the editor. Their effect is
already present at the destination.

```sh
dvn --json rebase -i --onto HEAD HEAD~8
dvn --json rebase -i --onto HEAD HEAD~8192
```

Rotate the order of the three builds for six runs after one warm-up
each. Measure the entire command, including the editor. The system
cache was left alone.

| Skipped | Previous median ms | Walk by position ms | Also reuse tree ms |
|---:|---:|---:|---:|
| 4 | 54.5 | 53.6 | 54.6 |
| 4,096 | 3,388 | 3,279 | 2,856 |

For the long run the previous range was 3,372–3,397 ms and the
final range was 2,844–2,894 ms. Process reads fell from 7.05 to
6.14 MiB. Writes stayed at 0.85 MiB and peak working sets were
about 12 MiB. All three gave identical output, including every
skipped subject in order. The branch, tip, log and file bytes
were unchanged. Status and the temporary directory were empty
and `fsck` passed before and after the runs.

## Compare changes on two branches

Compare the Windows release build of `629cf91` with the planner that
reuses the revisions verified during the walk. Use the same `value.csv`
starting at zero. On `main` increment the value by one in each of
2,048 commits. From the base, make another branch `flip` with 1,024
commits alternating between 1 and 0. Both branches change 0 to 1.
That change appears 512 times on `flip`. Only the 512 changes back
to 0 should remain when rebasing it onto `main`.

Run `dvn --json rebase -i UPSTREAM BRANCH` with an editor that
checks the list against the expected subjects in order and repeats
the first pick at the end. As in the earlier editor test, this
rejects the list before checkout. Alternate five measured runs
after one warm-up per build. Leave the system cache alone.

| Upstream | Branch | Picks | Previous median ms | Current median ms |
|---|---|---:|---:|---:|
| First 4 of flip | First 8 of main | 7 | 41 | 39 |
| First 8 of main | First 4 of flip | 2 | 40 | 38 |
| Base | main | 2,048 | 507 | 390 |
| flip | First 1,000 of main | 999 | 887 | 279 |
| flip | main | 2,047 | 1,468 | 460 |
| main | flip | 512 | 1,151 | 367 |

For the last two rows, process reads fell from 3.50 to 1.41 MiB
and from 2.80 to 1.17 MiB. Median peak working sets rose from
10.16 and 10.19 MiB to 10.72 MiB. At `--memory 32`, three runs
gave medians of 462 and 369 ms and peaks of 10.85 and 10.70 MiB.
Both builds agreed on output, status, branch, history, reflog
and file bytes. The temporary directory stayed empty between runs
and `fsck` passed before and after each series.

## Restore paths already staged for deletion

On Windows, compare the release build of `6f02bd8` with checkout
validating the requested names against its existing base tree.
Commit `keep.csv`, then add 1,200 files under `data` in one commit.
Each contains the two lines `i,v` and `1,1`. Run `dvn rm -r data`,
stage new content for `keep.csv` and edit it again. Only the current
commit still names the 1,200 paths.

```sh
dvn --json --memory 32 restore --staged --worktree --source HEAD~1 -- data/f00405.csv
dvn --json --memory 32 restore --staged --worktree --source HEAD~1 -- data
```

Alternate the two builds for five measured runs per command after
one warm-up each. Compare output, status, working bytes, history
and reflog after each run. Check there is no pending transaction
and run `fsck` before and after the series.

| Paths | Previous median ms | Current median ms | Previous reads MiB | Current reads MiB |
|---:|---:|---:|---:|---:|
| 1 | 21.8 | 20.8 | 0.18 | 0.12 |
| 1,200 | 1,352 | 230 | 70.42 | 0.12 |

The folder took 1,338–1,381 ms before and 217–252 ms after.
Median peak working sets were 8.73 and 8.80 MiB. All checks agreed.

## Restore many paths in the index

In a Windows repository, commit `keep.csv` and 8,192 files under
`d`, from `0000` to `8191`. Each numbered file has the two lines
`k,v` and `1,1`. Stage a second version of `keep.csv` and leave a
third on disk. Compare release builds of `ba31f92` and the ordered
path lookup. Keep output and the saved state ID identical. None
of the selected paths needs a change.

```sh
dvn --json --memory 32 restore --staged -- d/0001
dvn --json --memory 32 restore --staged -- d
dvn --json --memory 32 restore --staged -- 'd/0*'
```

For the long list pass every fourth name, starting at `d/0000`,
as a separate argument after `--`. Alternate five measured runs
after one warm-up per build with the system cache left alone.

| Selection | Previous median ms | Current median ms |
|---|---:|---:|
| One name | 46.0 | 45.9 |
| Whole folder | 49.4 | 50.4 |
| Pattern | 46.9 | 46.5 |
| 2,048 names | 403.0 | 49.9 |

The long list took 401–404 ms before and 50–51 ms after. Median
peak working sets were 13.37 and 13.39 MiB. Both read 0.66 MiB.
Status, file bytes, log and reflog agreed, with no pending
transaction. Run `fsck` before and after the comparison.
