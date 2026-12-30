# Table readers, comparisons and history

[Engineering roadmap](../../ROADMAP.md)

## File readers

### Render dates without importing another format

**2026-12-30.** [Calendar dates](../../dvn-core/src/table/calendar.rs)
are counted from 1970. Readers convert their own ticks and epochs.
Feather, R and Parquet share nanosecond rendering. NumPy retains
its fixed decimal places. [Text display](../../dvn-core/src/table/reader.rs)
keeps `null` distinct from the literal text in Feather and Parquet.

All 3,652,059 days in years 1 through 9999 matched Python's
`datetime`. Both builds agreed on the JSON, text and table IDs
of 13 files. Independent checks covered 912 R, Parquet and Feather
cells plus 144 NumPy values from days to attoseconds. The full
[reader check](../../scripts/crosscheck.py) matched 3,168,469 cells.
[Rounds 7500 to 7507](../../scripts/check-diff.py) covered 224 pairs,
1,241 changed rows, 448 restores and 32 damaged files restored.

### Read a signature across file pieces

**2026-12-30.** The probe identified an R file whose first piece
contained one byte. Opening the same file reported damage, even when
reading the next byte failed with an I/O error. The [reader](../../dvn-core/src/table/reader.rs)
now owns that distinction. The [stream](../../dvn-core/src/table/stream.rs)
reads across pieces for R, compressed images and MATLAB matrices.
[Plain and gzip tests](../../dvn-core/src/table/r_table/tests.rs) check
the header separately from a short stream and a failed read.

A plain and a gzip copy of the R fixture decoded byte for byte at
257 piece sizes each. Three of 102 image cases previously failed
with a split gzip signature. All 102 passed with the same NIfTI,
MRC and FITS samples, including backwards reads. Both CLIs agreed
on 618 reports. [Independent readers](../../scripts/crosscheck.py) matched
3,168,469 cells across 271 files. [Rounds 7400 to 7407](../../scripts/check-diff.py)
checked 224 pairs, 1,194 changed rows, 448 restores and 32 damaged
files restored exactly. The Windows damaged-file run passed with
`DVN_DAMAGED=1000-3000`.

### Separate reader tests from format fixtures

**2026-12-30.** [R](../../dvn-core/src/table/r_table/tests.rs) and
[Parquet](../../dvn-core/src/table/parquet_table/tests.rs) have their own
comparison tests. Both can open a [file in memory](../../dvn-core/src/table/test_data.rs)
without importing another format's mock file. SAS and Parquet reuse
the same piece IDs with their own read counters. The two production
modules went from 697 and 685 lines to 540 and 367. Their production
code is unchanged. The Windows test lists matched all 301 names,
including the five ignored tests. All 296 active tests passed.

### Share the loop that reads across pieces

**2026-12-30.** [Text](../../dvn-core/src/rows.rs) appends a range and
reports short input separately from I/O errors. Each reader decides
what can be used. [Stata](../../dvn-core/src/table/stata/long.rs) checks
the long string dictionary separately from the header. [Counting
compressed SAS rows](../../dvn-core/src/table/packed/tests/decode.rs)
now reuses the page header. Over 16 files and 8,000 rows the reader
requested 323,528 bytes instead of 332,344. Reading whole pages
still requested 577,536 bytes.

Both builds agreed on 618 commands, including 131 table IDs,
one refusal and 198 truncated files. A further 24 Stata cases
checked both sides of the 2 MiB and 65,536 record limits across
releases 117 to 119. The [independent readers](../../scripts/crosscheck.py)
agreed on all 3,168,469 cells across 271 files. [Comparison
rounds](../../scripts/check-diff.py) 7300 to 7307 checked 224 pairs and
restored 448 versions and 32 damaged files exactly. The [damage
tests](../../dvn-cli/tests/damaged/mod.rs) passed seeds 1000 through 2999.
All 299 previous Windows core tests remain, including five ignored
cases. Two new tests cover short reads and the SAS byte count.

### Read fixed-width IPAC tables without changing earlier IDs

**2026-12-29.** Captions containing bars could gain or lose a
[table ID](../../FORMAT.md#table-ids). Swapping units and missing markers
could preserve that ID while changing the meaning of `null`.
The [IPAC reader](../../dvn-core/src/table/ipac.rs) uses aligned headers
and spaces at field boundaries for display, comparison and history.
The ID request tries the original delimited interpretation first
and identifies it in a note. Across 324 files with two captions,
comments, quotes, bars and different endings, all 180 prior IDs
matched the previous executable and the other 144 gained IDs.
Every displayed row agreed with Astropy. The [independent check](../../scripts/reader_checks/text.py)
also compared 128 typed cells and detected all 48 mutations.

[CLI tests](../../dvn-cli/tests/tables/ipac.rs) cover the colliding IDs,
both storage profiles, merges, a deletion, a missing marker, damage,
duplicates and exact restoration. [Reader tests](../../dvn-core/src/table/ipac/tests.rs)
split records at every byte. A [preview](../../dvn-core/src/peek/tests.rs)
of a logical file over 1 GiB stops inside the first MiB.

### Check a literal quote before a separator

**2026-12-29.** With the header `id,width,item`, changing
`1,6",desk` to `1,6",chair` gave zero matches for
`diff --changed-in item`. The keyed diff fell back to bytes and
history rejected the file. The [field splitter](../../dvn-core/src/rows/delimited.rs)
now shares the record reader's rule for opening quotes. Retry only
if the original fields have the wrong count and a quote is left open.
Accept the second split only if the width matches and the quotes
close. The [table ID test](../../dvn-cli/tests/ident/mod.rs) fixes the
existing ID for paired quotes in `1,a"b,c"d,first`.

Across four separators and two line endings, the [command test](../../dvn-cli/tests/reproduce/mod.rs)
and a generated check covered plain, escaped, paired and incomplete
fields. The latter corrected 16 displays, left the other 64 intact,
and preserved 32 table IDs and 48 refusals. All 72 diffs, 24 histories,
eight duplicate reports and 40 byte-for-byte restores matched the
expected results. On a [300,000-row history](../../benchmarks/history.md#a-quote-inside-a-measurement)
the old and new timing ranges overlapped on previously accepted inputs.

A byte-by-byte reference agreed on 600,000 width checks across
200,000 generated records. These included 44,138 cases that used
the second split. All 26 focused tests passed on Ubuntu 26.04
under WSL2.

On Windows, all 742 previously passing tests and four new tests
passed. Nine remained ignored. Formatting, Clippy and documentation
checks passed. All 2,205 public declarations matched.
The ordinary build checked 112 pairs, 224 restores and 16 restores
of damaged files. It agreed with the reference readers on all
3,168,341 cells and detected all 6,715 deliberately altered cells.

### Count lines and check the final IPAC record

**2026-12-29.** Two 64.85 MiB files had 2,000,000 records after
four header lines. One had a digit under a separator in the last
record. A standalone check of the declared positions in 34-byte
records accepted the first file and rejected the second. It made
one pass before returning any answer. Checking positions while
counting lines took 15.8 and 15.7 ms versus 10.6 and 11.0 ms for
counting alone over 11 alternating runs. This tested the cost of
checking positions with one known layout. IPAC recognition stays off.

The [line counter](../../dvn-core/src/peek/lines.rs) now uses the same
byte counter as the CSV reader. For `show --json --limit 2` on the
two files and an equally sized CSV, median times fell from 37, 37
and 39 ms to 21 ms each over nine alternating runs after warm-up.
Both builds gave identical output and read 65.10 MiB per file.
For a file just over 1 GiB, the same preview read only 256 KiB
and omitted the line count. Replacing the last separator with a
digit gave the same preview. A header alone cannot prove that
every record has unambiguous boundaries.

### Keep record boundaries separate from table identity

**2026-12-29.** In a file containing `1,6"` followed by `2,8 mm`,
`show` displayed both rows. A search for `id=2` reported
`not-a-table`. The [single-file reader](../../dvn-core/src/table/csv/single.rs)
had applied the legacy quote rules for `t1` to every lookup in a
text file. It now uses the record reader for history. The
[table walker](../../dvn-core/src/table/csv/side.rs) handles seeking and
presenting the validated rows. The [scanner](../../dvn-core/src/table/csv.rs)
went from 679 lines to 409.

The [regression test](../../dvn-cli/tests/reproduce/mod.rs) follows a
correction, rejects a duplicate and checks the original refusal to
give this file a table ID. On Ubuntu 26.04 under WSL2 this test
passed along with the multiline and composite key tests.

On Windows, eight histories varied the separator (comma, tab,
semicolon or pipe) and line ending (LF or CRLF). All contained a
quoted field spanning two lines. The previous build rejected 24 of
32 lookups. The new one returned the 24 expected histories and
identified all eight duplicates. Both builds gave the same display,
eight table IDs and 24 refusals. All eight restores matched the
original bytes. In 24 separate files with a quote before a separator,
both builds agreed on the outcomes described above.

Across both changes the Windows workspace passed 742 tests with
nine ignored. All 738 previously passing tests and all ignored cases
were accounted for. Formatting, Clippy, documentation and all 2,205
public declarations checked out. The ordinary build agreed on
3,168,341 cells in 263 files and passed 112 paired comparisons,
224 restores and 16 restores of damaged files.

### Identify columns in fixed-width text

**2026-12-29.** For the same record `0010042020-999`, pandas read
the first field as `001004` with widths 6, 4, 4 and `0010` with
widths 4, 6, 4. The last field could be a value or a missing code.
Keep plain text as lines without a schema.

With four aligned IPAC header lines, Astropy 8.0.3 agreed on all
24 generated files under all three separator conventions. These
varied widths, comments, line endings and the final newline. They
preserved leading zeros, an internal space and literal `null` while
recognising two missing codes. With a `7` below a header separator,
Astropy assigned it to the left field, the right field or neither
depending on the convention. One of its own sample rows had this
ambiguity.

## Diff and row comparison

### Stop row scans when a piece returns no bytes

**2026-12-30.** A [bounded test source](../../dvn-core/src/rows/tests.rs)
caught two scans requesting the same missing bytes again. The ordinary
disk and repository sources already check reads. [Row comparison](../../dvn-core/src/rows.rs)
now shares the short read check with CSV and IPAC. The prefix and
suffix shortcuts require matching pieces with bytes remaining.

Both builds agreed on 356 commands at 32 MiB with one and four
workers, including 96 comparisons of quoted records spanning read
boundaries and eight table ID refusals. The [independent checks](../../scripts/crosscheck.py)
matched all 485,345 cells for text, IPAC and table IDs.

### Select paths for diff without repeating the full scan

**2026-12-30.** [Diff](../../dvn-core/src/diff/select.rs) looks up paths
in both versions and the conflict map. A [staged comparison of
2,048 names](../../benchmarks/checkout.md#compare-selected-paths-in-the-index)
fell from 117 to 51 ms with the same peak working set. Both builds
agreed on 288 text and JSON reports including 128 refusals.
The [conflict test](../../dvn-cli/tests/merge/history.rs) checks an
overlapping selection and a late error. With the same working
files, 48 path lists and counts agreed with Git 2.45.2. The
[compatibility notes](../../docs/git-compatibility.md#what-changed)
explain the different working copies after a delete/modify conflict.

### Bound temporary storage for multi-column keys

**2026-12-29.** [Parquet and Feather](../../dvn-core/src/table/lookup/columns.rs)
intersect two bitmaps. A dense window takes 4 KiB instead of 144 KiB.
On [524,288 rows](../../benchmarks/history.md#intersect-matches-in-a-window)
the dense Parquet lookup fell from 19.70 to 18.17 ms. Sparse runs
overlapped. All 4,096 combinations of three fields over four rows
agreed with a row scan. The old and new builds gave identical answers
on 48 further files and 80 damaged copies. The [reader cross-check](../../scripts/crosscheck.py)
matched 1,155,628 cells across 44 Parquet and Feather files.

### Bound a short keyed listing

**2026-12-29.** [Row positions](../../dvn-core/src/table/diff/keyed/positions.rs)
now use gaps for additions and retain only the earliest removals
that can be shown. A worker asking for changes 2 to 4 kept 10,000
matches. [Four suffice](../../dvn-core/src/list.rs). The [three-row listing](../../benchmarks/keys.md#short-listings)
fell from 299 to 276 ms and now fits on a 19 MiB volume. Both builds
agreed on 576 comparisons. Deep offsets still use the full sort.

### Compare rows by position or by key

**2026-12-29.** [Sorted runs](../../dvn-core/src/table/diff/keyed/runs.rs)
cut [one million rows per side](../../benchmarks/keys.md) at 32 MiB from
1.83 to 0.77 s. Both interruption and a [full volume](../../scripts/check-pair-space.py)
left the inputs intact. A retry found the expected changes. The
[reader checks](../../scripts/crosscheck.py) agreed on all 3,168,469 cells
in 271 files and detected 6,763 mutations. [Paired comparisons](../../scripts/check-diff.py)
verified 498 changed rows, 224 exact restores and 16 damaged files.

### Share the work of comparing two versions

**2026-12-29.** The [diff walk](../../dvn-core/src/diff/repository.rs)
now delegates [path selection](../../dvn-core/src/diff/select.rs),
[working file reads](../../dvn-core/src/diff/working.rs) and
[reporting a pair](../../dvn-core/src/diff/pair.rs). The CPU and CUDA
scanners share the [test for reusing an old cut](../../dvn-core/src/reuse/prior.rs).
The [table summary](../../dvn-core/src/table/diff/summary.rs) and
[row listing](../../dvn-core/src/table/diff/listing.rs) share one column
selection. SPSS separates [dictionary records](../../dvn-core/src/table/spss/dictionary.rs)
from [row layout](../../dvn-core/src/table/spss/dictionary/layout.rs).

The [stash](../../dvn-core/src/stash.rs) uses the exact paths and trees
prepared by [add](../../dvn-core/src/index/add.rs). Before this change a
quoted pattern failed even when Git stashed the matching files. The
[regression test](../../dvn-cli/tests/later/stash.rs) restores the staged
and working copies separately while leaving other edits alone.
[Merge tests](../../dvn-cli/tests/merge/history.rs) cover a folder, overlapping
patterns and an edited conflict. The latter used to count two files
with only one compared.

On Windows, a [single walk of two trees](../../dvn-core/src/model/changes.rs)
replaced repeated sets of path names in merge, replay, stash, checkout,
index comparisons and changed-path filters. It agreed with direct
lookups for all 6,561 pairs of four-path trees with two possible IDs
or no file per path. With 100 changes in 100,000 paths the median
time to collect their names fell from 25.06 to 0.94 ms over 11 runs.
This measures just the in-memory walk.

For [working diffs](../../dvn-core/src/diff/tests.rs), the probe committed
128 identical 72 KiB CSV files and changed one byte in each affected
file. `Watch` counts bytes processed by dvn, including reads to
interpret a changed file. It cannot measure physical disk traffic.

| Operation | Bytes before | Bytes after |
|---|---:|---:|
| `diff --stat`, all 128 changed | 18,874,368 | 9,437,184 |
| `diff_items`, stop at the first file, only that file changed | 10,027,008 | 589,824 |
| Either operation, clean working tree | 9,437,184 | 9,437,184 |

The median of nine runs fell from 116.6 to 69.1 ms for the first
case and from 49.5 to 1.4 ms for the second. The callback reads one
file at a time so cancellation leaves later files untouched. A clean
tree pays for this in lost parallelism. The callback took 59.1 ms
instead of 49.0 ms. Written summaries still scan small files together.

The four longest production functions handled repository diffs,
chunk scanning, table reports and SPSS input. After the split their
entry points measure 44, 138, 83 and 36 lines respectively, including
documentation. The longest remaining workspace function outside tests
is 195 lines. No Rust file exceeds 690 lines.

The workspace passed 718 tests with nine ignored. The CUDA build
passed 236 core tests, including device failure and CPU agreement.
All 2,205 public declarations matched. The two executables agreed
on 228 CLI comparisons outside the corrected cases, 117 SPSS inputs
including damaged dictionaries, and 76 byte-for-byte exports across
both write orders. The independent checks again read 3,168,141 cells
in 263 files, with none unread and all 6,675 injected changes found.
Four rounds of paired checks covered 104 pairs and 442 changed rows.
The ordinary CLI restored 208 versions and eight damaged files.

## Row history and key lookup

### Check keyed changes back to a Git tag

**2026-12-30.** The [history check](../../scripts/check-key-history.py)
writes CSV and Parquet in the same Git project. It distinguishes
`001004` from `1004`, reorders the rows, clears the rate, removes the
row, restores it with a correction and withdraws the correction. A
Git tag names that point. A later revision duplicates the key.

On Windows all 14 exports matched the input bytes. Python's CSV
reader and PyArrow supplied the expected values for ten comparisons
of consecutive versions and two histories ending at the tag. An
empty CSV field, a Parquet null and an absent row stayed distinct.
Reordering produced no change to the selected observation. At the
duplicate both logs exited 2 with `duplicate-key` and both diffs
explained the ambiguous key without reporting a row count.

The same check now gives Alice and Bob different corrections to
`001004` on separate branches. A third author resolves the Git conflict
in `dvn.lock` once with `--ours` and once with `--theirs` in separate
projects. In fresh Windows clones, both formats restored the selected
bytes and `log --key` at the Git tag returned just the original entry
and the selected author's correction. All eight exports matched.
The commit IDs, authors and values agreed with the writers' records
and independent readings. Both clones passed `verify` and `fsck`.

**0.10 review, 30 December 2026.** Repeat both choices with a new
correction saved before the Git merge completes. After selecting
`dvn.lock`, use `dvn checkout --lock` to bring the chosen side's
bytes along. The resolver changes `001004` to 8.75 and reverses
the rows. The other key, `1004`, keeps its original rate.

The 0.9.0 executable passed on Windows and Linux x64 with PyArrow
21 and 27 respectively. Per platform, four fresh clones matched
the expected graph, including the order of the merge parents.
All 20 exports and 16 keyed histories across the merge cases agreed.
The new value followed the selected parent's 6 or 7.5 and the
resolver's data commit appeared exactly once. The row that only
moved still had one entry. All four clones passed `verify` and `fsck`.

Two more clones per platform exercised withdrawal. Before finishing
the Git merge the resolver restored the exact bytes chosen from the
parent, including the Parquet metadata, and saved them again. Each
history of `001004` showed the correction and the withdrawal with
their separate IDs. Across all six merge cases per platform, 36 exports
and 24 keyed histories matched. The earlier seven-version linear
history and duplicate-key checks also passed.

**2026-12-30.** Alice and Bob independently set `001004` to 6 but
changed `1004` to 8.5 and 4.5 respectively. Choosing Alice's file
gave Alice credit for `1004` and Bob, the first parent, credit for
`001004`. Choosing Bob's file gave Bob credit for both. This agrees
with `git log -- path` in a control with each rate in its own file.
The published 0.9.0 wheels passed all eight merge cases on Windows
and Linux x64. On each platform 46 exports matched the original
bytes and 32 keyed histories matched the expected authors and values.

Two more clones per platform tested a deletion against a correction.
Alice removed `001004` while Bob changed its rate to 6. Choosing
Alice's file showed her removal, with a missing new row. Choosing
Bob's showed his correction. The similar key `1004` kept its single
entry. The Windows and Linux 0.9.0 wheels passed all ten merge
cases with 54 exports and 40 keyed histories per platform.
Repeating the ten cases with the newly packaged Windows executable
and a Linux debug build gave the same results. The seven-version
linear history and duplicate-key controls passed in each run.
Both release-mode executables from the [local package rehearsal](repository.md#check-upgrades-with-published-wheels)
also passed the complete check after the external staging changes.

### Check the cost of reading a second Parquet piece

**2026-12-29.** In [ten generated histories](../../benchmarks/history.md#when-a-parquet-key-spans-pieces),
later key columns occupied additional pieces in 226 of 800 groups.
Earlier fields ruled out 202 of those groups. With a wide year,
the reader used 69.18 MiB under Gear and 43.91 MiB under fixed
chunking. Keep the existing rule against reading ahead. All 50
changes agreed with PyArrow in both text and JSON.

### Check IPAC records while following a key

**2026-12-29.** A [forward-only reader](../../dvn-core/src/table/ipac/tests.rs)
checks each record once, including errors and duplicates after a match.
Across three revisions of 500,001 rows the [single pass](../../benchmarks/history.md#a-single-pass-over-ipac-records)
cut median lookup time from 478 to 257 ms and process reads from
4.79 to 2.40 MiB with the same three changes in text and JSON.
On a sparse NTFS file over 1 GiB, both limits and a range starting
at row 257 returned bounded previews without claiming a row count.

### Reuse Parquet keys beside changed columns

**2026-12-29.** An edit next to a two-column key repeated nine
[reader requests](../../dvn-core/src/table/parquet_rows/tests/groups.rs).
One now suffices when the piece containing the first column also
holds the other key columns. The [benchmark](../../benchmarks/history.md#two-key-columns-in-one-piece)
fell from 164 to 67 ms. Both builds took 84 ms with a wide second
column. Check actual byte traffic before extending this across
pieces. A miss on the first field should never fetch another piece.

### Read delimited records once during key lookup

**2026-12-29.** The [record reader](../../dvn-core/src/table/csv/lines.rs)
keeps the header for the scan and counts physical lines while finding
records. A lookup no longer builds a seek index. [Tests](../../dvn-core/src/table/csv/tests.rs)
check the bytes requested, backward seeks and late errors. Splitting
a UTF-8 byte order mark could end a quoted record early. All splits
now agree. Two builds gave identical answers for all 480 table ID,
keyed diff and history checks on 160 files, including errors.
[Timings](../../benchmarks/history.md#a-single-pass-over-delimited-rows) overlap.

### Reuse the Parquet columns that ruled out a match

**2026-12-29.** A [three-field lookup](../../dvn-core/src/table/parquet_rows/tests/groups.rs)
repeated 18 reads after only the venue changed. It now needs none
when the firm and year already rule out the group. The search keeps
a fixed number of digests even for wide keys. Tests cover moved
groups, changes across windows, failed reads, eviction and duplicates.
In [ten revisions](../../benchmarks/history.md#when-two-fields-rule-out-a-group)
the median fell from 172 to 150 ms and reads from 69.12 to 60.59 MiB.
The 16-field control took about 94 ms in both builds.

### Reuse a Parquet lookup when the first field rules out a group

**2026-12-29.** When the first field ruled out a match, the
[reader test](../../dvn-core/src/table/parquet_rows/tests/groups.rs)
went from nine page requests to zero. In [ten histories](../../benchmarks/history.md#when-the-first-field-rules-out-a-group)
both builds matched all 50 changes checked with PyArrow. The 36
three-column queries matched all 75 transitions. A repeated key
at either end still identified the offending commit.

The [benchmark](../../scripts/observation-bench.py) now checks that each
commit creates a revision. With 74,917 rows a local edit had been
overwritten by the value under observation, producing one revision
instead of two. The edit now always targets a different row. All
benchmark modes passed.

Rebuilding a stale standalone Windows test target restored all 264
tests including the six group tests. The workspace passed 750 tests
on Windows. Under WSL2, 144 table and command tests passed.

### Check encoded Parquet pages after a piece changes

**2026-12-29.** A [local experiment](../../benchmarks/history.md#checking-the-encoded-pages-after-a-miss)
checked the encoded key columns after a miss in the manifest cache.
The two builds agreed with PyArrow on all 30 changes. When a
neighbouring column was rewritten, the second check cut the lookup
from 398 to 274 ms. With a wide second key, reads rose from
69.18 to 90.98 MiB. The extra check would also make a search
depend on pages it can skip today. The reader keeps the original
piece check.

### Reuse unchanged Parquet key columns across revisions

**2026-12-29.** During one `log --key`, the [reader](../../dvn-core/src/table/parquet_rows/groups.rs)
identifies complete key columns from their paths, types, codecs,
dictionaries and pages. The [shared cache](../../dvn-core/src/table/lookup/blocks.rs)
holds only a relative row or a checked absence. It uses the same
allowance and expiry as fixed rows. Display values always come from
the version being examined.

The [moved and repeated group test](../../dvn-core/src/table/parquet_rows/tests/groups.rs)
went from 108 page reads after the first lookup to zero. The second
copy still reported a duplicate and the next clean version found the
right row. Other tests cover a changed key, different interpretations
of identical integers, equal-length chunks in one piece, limited space
and a damaged page on two successive searches.

In the [16-revision benchmark](../../benchmarks/history.md#unchanged-key-columns-in-parquet)
with 524,288 rows per version, both builds returned all seven changes.
For local edits, median time fell from 400 to 94 ms with default
pieces and from 510 to 219 ms with fixed pieces. Whole-column rewrites
had overlapping times and identical median reads. The 36 three-column
queries below still returned 75 changes. Eight more queries for the
last row and an absent key matched all 34 expected changes across
the four benchmark histories. On Ubuntu 26.04 under WSL2,
129 table tests and 11 command tests passed, with two ignored.

### Search key columns in Feather

**2026-12-29.** The [column matcher](../../dvn-core/src/table/lookup/columns.rs)
intersects rows in key order for both Feather and Parquet. The
[Feather reader](../../dvn-core/src/table/feather/key.rs) searches the
key fields directly. The [command tests](../../dvn-cli/tests/feather/mod.rs)
cover the last batch, dictionary values, missing and literal
`null`, large integers, long strings and a duplicate key.

On a [19-column history](../../benchmarks/history.md#follow-two-columns-in-feather)
with eight revisions of 200,000 rows, the median fell from 485 to
345 ms for one output column and from 849 to 349 ms for all 17.
Both builds read 15.14 MiB and agreed on the values and commits.

Changing the selected columns after a match in the last batch
made the first implementation read that batch twice. The reader now
requests the display columns for the [last batch](../../benchmarks/history.md#a-match-in-the-last-feather-batch)
if no earlier row matched. For a file of one batch, reads fell
from 27.14 to 15.16 MiB, back to the original amount. The
[test source](../../dvn-core/src/table/test_data.rs) counts bytes for
both fixed rows and Feather batches.

The same three-column queries used for Parquet below returned all
75 expected changes from Feather. These five files varied the order
of the columns and rows, batch sizes, dictionary encoding and LZ4
and Zstandard compression. The [observation benchmark](../../scripts/observation-bench.py)
checked both builds in all six modes. On Ubuntu 26.04 under WSL2,
126 table tests and 11 Feather and Parquet command tests passed,
with two ignored table tests.

The Windows workspace passed 738 tests with nine ignored. All
728 previously passing cases and all ignored cases were accounted
for. The ten additions cover cache pressure, composite keys,
nested values and reading the final batch once. Formatting, Clippy
and documentation checks passed. All 2,205 public declarations
matched. The ordinary CLI passed the independent reader and restore
checks below.

### Follow a composite key in Parquet

**2026-12-29.** A single-file Parquet reader looks up display values
by row number. Its comparison rows occupy zero bytes, so the general
scan rejected a valid file as damaged. The [column search](../../dvn-core/src/table/parquet_rows/key.rs)
now handles single and composite keys and leaves the other columns
compressed until a unique row is known. The [tests](../../dvn-core/src/table/parquet_rows/tests/keys.rs)
cover leading zeros, missing fields, nested keys, unrelated damaged
pages and duplicates across row groups.

On a 24,000-row history, a row-by-row reference and the column
search agreed with PyArrow on all five changes across six versions.
Both caught a duplicate at either end even after a later commit
removed it. On the [wider benchmark](../../benchmarks/history.md#follow-two-columns-in-parquet)
with 200,000 rows and eight revisions, the median fell from 405 ms
for the working reference to 164 ms for the column search. The
previous build could not complete the query.

### Follow a key after the cache fills

**2026-12-29.** In the [pressure benchmark](../../benchmarks/history.md#when-recent-rewrites-fill-the-cache),
40 recent rewrites of a Stata table left no space for the following
40 revisions of local edits. At 32 MiB, all 128 million older rows
were scanned. The [cache](../../dvn-core/src/table/lookup/blocks/cache.rs)
now reclaims entries between tables when a lookup ran out of room.
It keeps the entries used in the previous two tables so alternating
layouts can still share results. A retired layout or block number is
never reused.

The new lookup skipped 124,051,156 of those older rows. The median
fell from 6.97 to 4.90 seconds on Windows. With local edits alone both
builds took about 1.44 seconds. Full scans and both builds returned
the expected 21 changes. The [reader tests](../../dvn-core/src/table/diff/tests/keys.rs)
use tiny budgets to force repeated sweeps and check duplicate keys.

### Follow a key when the layout changes

**2026-12-29.** The [query](../../dvn-core/src/table/lookup.rs) resolves
names and reads the selected values in each revision. The
[key scan](../../dvn-core/src/table/lookup/key.rs) checks spelling and
uniqueness. The [block cache](../../dvn-core/src/table/lookup/blocks.rs)
keeps matches and misses for each layout within one search. A row
that crosses a boundary can have several known continuations. A row
spanning three pieces requires a scan of just that row.

The [reader tests](../../dvn-core/src/table/diff/tests/keys.rs) compare 288
lookups with full scans across rotations, changed offsets, reordered
columns, missing keys and duplicates. They also check byte order and
count reads when an earlier layout or neighbouring piece returns.
The [Stata benchmark](../../scripts/observation-bench.py) checks which
commit introduced each duplicate, at either end of the table.

At 32 MiB on Windows, alternating the column order across 100 revisions
of three million rows gave the same 26 changes as full scans. The
median fell from 8.73 to 1.47 seconds, with 10,527 of 11,165 blocks
reused. With stable columns both builds read 37.43 MiB and took
about 0.82 seconds. A separate eight-revision check at 100 million
rows skipped 598.9 million of 800 million row comparisons and found
all five changes. See the [measurements](../../benchmarks/history.md#moving-rows-and-changing-column-order).

In a clone of the larger table, full scans and cached lookups both
identified the commit with a duplicate at row 1 or 100,000,000 even
after the next commit removed it. The Windows workspace passed 728
tests, including four new ones, with nine ignored. All 2,205 public
declarations matched.
The independent checks agreed on 3,168,141 cells and detected all
6,675 changes to reference values. Clippy and formatting passed.

### Follow one value through a long history

**2026-12-29.** The [benchmark](../../benchmarks/history.md) checks eight
changes to `gvkey=001004,fyear=2020` in a Stata table, in the original
and a fresh clone. With sparse edits to three million rows over 24
revisions, reusing [key lookups](../../dvn-core/src/table/lookup/blocks.rs) cut the
median from 1,041 to 106 ms. The longest history in that run had 100,000
rows and 100 revisions. Rewrites still require a scan. The
[reader tests](../../dvn-core/src/table/diff/tests/keys.rs) count bytes and exercise
repeated pieces, split rows and changed layouts. The
[CLI test](../../dvn-cli/tests/tables/stata.rs) requires `duplicate-key` with
either the first or last piece unchanged. A separate correctness run
on 300,000 rows and 24 revisions moved rows, reversed column order
and removed and reinserted the key. Both builds returned the eight
expected changes and rejected a duplicate in the original and clone.
The [layout tests](#follow-a-key-when-the-layout-changes) extend
these measurements to scattered edits.

## Parquet columns and nested values

### Fixed-length Parquet columns

**2026-12-29.** The existing reader compares fixed-length byte arrays.
A missing value is null. At the tested widths of 2, 7 and 16 bytes,
zero bytes, spaces and non-UTF-8 bytes are values. The
[paired checks](../../scripts/check-diff.py) compare PyArrow values with dvn,
damage a page and confirm that dvn leaves the change count unknown. They
check file IDs and restore the damaged bytes with `--memory 32MiB`.
Plain text without a schema is a separate question above.

### Lists within Parquet lists

**2026-12-29.** The [reader](../../dvn-core/src/table/parquet_rows/nested.rs)
now distinguishes a missing list, `[]`, `[null]`, `[[]]` and `[[null]]`.
[PyArrow comparisons](../../scripts/reader_checks/arrow.py) checked both page versions,
up to three list levels, small pages and fixed-size pairs. The
[paired checks](../../scripts/check-diff.py) verify row and column counts,
values, damaged pages, IDs and restoration as for fixed-length bytes.
The [regression test](../../dvn-cli/tests/tables/parquet.rs) changes one value after
an empty inner list. The [damage tests](../../dvn-cli/tests/damaged/mod.rs)
included this fixture in 2,000 cases per input (`DVN_DAMAGED=1000-3000`).
Lists of records are covered below.

### Read Parquet lists of records

**2026-12-29.** The [schema](../../dvn-core/src/table/parquet_rows/shape.rs)
identifies the level at which each list exists and the level at which
the record is present. [Row assembly](../../dvn-core/src/table/parquet_rows/nested.rs)
preserves the difference between a missing list, `[]`, `[null]` and
`[{"n":null}]`. The [regression tests](../../dvn-core/src/table/parquet_rows/tests/records.rs)
check both page versions and reject inconsistent counts.

PyArrow 21.0.0 sometimes leaves empty and missing lists out of the
version two null count for a numeric member. On 2,000 generated
pages, the count always matched either all positions or the positions
that represented list elements. A separate check compared 168 files
with PyArrow across one to three list levels, two page versions and
plain, dictionary, delta and byte-stream split encodings.

### Read records that contain lists

**2026-12-29.** With a stable ID and six different records,
`diff` warned about a nested column but reported zero changed
rows. The [schema](../../dvn-core/src/table/parquet_rows/shape.rs)
now records each list and member in order. A repetition keeps
the enclosing record open. A missing record, `{"n":null}`,
`{"n":[]}` and `{"n":[null]}` remain distinct. The
[paired check](../../scripts/check-diff.py) now reports all six changes.
The [reader tests](../../dvn-core/src/table/parquet_rows/tests/records.rs)
also reject attempts to continue an empty list.

Across 12 nesting patterns, two page versions, two scalar types
and plain and dictionary encodings, all 107,232 rows in 96 files
agreed with PyArrow. A separate three-column key check compared
36 queries with direct selection from five shuffled versions of
33,519 rows. All 75 changes matched, including changes to the list
inside a record.

The [independent readers](../../scripts/reader_checks/arrow.py) agreed on
3,168,341 cells across 263 files, with none unread and all 6,715
injected changes detected. Four paired rounds covered 112 pairs,
498 changed rows, 224 exact restores and 16 damaged files restored.
