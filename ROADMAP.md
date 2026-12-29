# Engineering roadmap

These are proposed investigations in priority order. Start with one
question and check what has already landed. A reproduced risk to data or
history takes precedence over performance work. See the
[engineering guide](docs/engineering.md) for how to judge a change.

## 1. Check overlapping restores on macOS

**2026-12-29.** Repeat the Windows and Linux restore test on APFS.
Check locks and independent edits before and after publication.

## 2. Remove only temporary files that this writer created

**2026-12-30.** In a temporary Git repository, `dvn git on` failed
to create `.dvn-new-<pid>` beside `.gitattributes`, then removed the
pre-existing file. Fix [Git file updates](dvn-cli/src/git/files.rs)
first. Preserve hook modes and check both failure and retry.
[Metadata](dvn-core/src/format.rs), [tags](dvn-core/src/tags.rs) and
[the lock](dvn-core/src/lock.rs) have similar error paths with different
temporary names. Give installation one owner. Keep the ordering of
syncs, replacement rules and recovery after interruption.

## 3. Reuse private temporary directories for transfers

**2026-12-30.** [Transfer staging](dvn-core/src/wire/receive.rs)
constructs a directory name from the process ID and clock, then
removes it by hand. With 16 threads, 56 of 4,608 directory creations
on Windows failed because another thread chose the same name.
An isolated test with `tempfile` passed all 4,608. Check Unix mode
0700 at creation and use the helper in real transfers. Check an
interrupted request, retry, overlapping requests and cleanup on
Windows. A push over HTTP needs only the outgoing request file.

## 4. Keep the roadmap easy to scan

**2026-12-30.** Almost a thousand lines of completed work now
separate the queue from its maintenance instructions. Keep the
current evidence here and group older results by operation. Verify
every link and retain the controls, unsuccessful attempts and limits.

## Completed investigations

### Render dates without importing another format

**2026-12-30.** [Calendar dates](dvn-core/src/table/calendar.rs)
are counted from 1970. Readers convert their own ticks and epochs.
Feather, R and Parquet share nanosecond rendering. NumPy retains
its fixed decimal places. [Text display](dvn-core/src/table/reader.rs)
keeps `null` distinct from the literal text in Feather and Parquet.

All 3,652,059 days in years 1 through 9999 matched Python's
`datetime`. Both builds agreed on the JSON, text and table IDs
of 13 files. Independent checks covered 912 R, Parquet and Feather
cells plus 144 NumPy values from days to attoseconds. The full
[reader check](scripts/crosscheck.py) matched 3,168,469 cells.
[Rounds 7500 to 7507](scripts/check-diff.py) covered 224 pairs,
1,241 changed rows, 448 restores and 32 damaged files restored.

### Read a signature across file pieces

**2026-12-30.** The probe identified an R file whose first piece
contained one byte. Opening the same file reported damage, even when
reading the next byte failed with an I/O error. The [reader](dvn-core/src/table/reader.rs)
now owns that distinction. The [stream](dvn-core/src/table/stream.rs)
reads across pieces for R, compressed images and MATLAB matrices.
[Plain and gzip tests](dvn-core/src/table/r_table/tests.rs) check
the header separately from a short stream and a failed read.

A plain and a gzip copy of the R fixture decoded byte for byte at
257 piece sizes each. Three of 102 image cases previously failed
with a split gzip signature. All 102 passed with the same NIfTI,
MRC and FITS samples, including backwards reads. Both CLIs agreed
on 618 reports. [Independent readers](scripts/crosscheck.py) matched
3,168,469 cells across 271 files. [Rounds 7400 to 7407](scripts/check-diff.py)
checked 224 pairs, 1,194 changed rows, 448 restores and 32 damaged
files restored exactly. The Windows damaged-file run passed with
`DVN_DAMAGED=1000-3000`.

### Keep a forgotten file notice with its answer

**2026-12-30.** With a notice in a history or tree reply, a two-commit
clone passed `fsck` but could not restore the first version. A stale
file answer in an HTTP push had the same effect. The [receiver](dvn-core/src/wire/receive.rs)
now takes notices only for files requested in that answer. [HTTP push](dvn-core/src/http/backend.rs)
uses the exact question asked under lock. Conflicting answers left
the server's `HEAD` unchanged. A clean retry restored both versions.

Five malformed or interrupted fetches left the working file and
tracking history unchanged and no temporary directory behind.
All 15 restores after retry matched the source. In 16 mixed-build
push and clone cases over stream and HTTP, `gc` and `fsck` succeeded,
a genuinely forgotten version stayed unavailable and both retained
versions were restored exactly.

### Check chunk requests before looking in the store

**2026-12-30.** At 65,537 IDs the stream handler used to look for
missing chunks and report damage. Both [handlers](dvn-core/src/wire.rs)
now reject that request before lookup. Both reached the empty store
at 65,535 and 65,536. The limit applies only to chunk requests.

Reading 65,536 IDs now borrows the 2 MiB message. Decoding and
summing one byte per ID fell from 354 to 11 microseconds over
seven paired Windows runs. Walking the bytes directly took 11 in both.
For 32 full batches [HTTP push](dvn-core/src/http.rs) produced the
same retry ID in 13 ms instead of 71, with peak working set down
from 135 to 68 MiB over five pairs. These measure the two functions
in isolation. All 16 local push, clone, pull and restore cases passed
with the two builds trading roles across stream and HTTP, both
chunk profiles and both storage modes.

### Stop row scans when a piece returns no bytes

**2026-12-30.** A [bounded test source](dvn-core/src/rows/tests.rs)
caught two scans requesting the same missing bytes again. The ordinary
disk and repository sources already check reads. [Row comparison](dvn-core/src/rows.rs)
now shares the short read check with CSV and IPAC. The prefix and
suffix shortcuts require matching pieces with bytes remaining.

Both builds agreed on 356 commands at 32 MiB with one and four
workers, including 96 comparisons of quoted records spanning read
boundaries and eight table ID refusals. The [independent checks](scripts/crosscheck.py)
matched all 485,345 cells for text, IPAC and table IDs.

### Separate reader tests from format fixtures

**2026-12-30.** [R](dvn-core/src/table/r_table/tests.rs) and
[Parquet](dvn-core/src/table/parquet_table/tests.rs) have their own
comparison tests. Both can open a [file in memory](dvn-core/src/table/test_data.rs)
without importing another format's mock file. SAS and Parquet reuse
the same piece IDs with their own read counters. The two production
modules went from 697 and 685 lines to 540 and 367. Their production
code is unchanged. The Windows test lists matched all 301 names,
including the five ignored tests. All 296 active tests passed.

### Share the loop that reads across pieces

**2026-12-30.** [Text](dvn-core/src/rows.rs) appends a range and
reports short input separately from I/O errors. Each reader decides
what can be used. [Stata](dvn-core/src/table/stata/long.rs) checks
the long string dictionary separately from the header. [Counting
compressed SAS rows](dvn-core/src/table/packed/tests/decode.rs)
now reuses the page header. Over 16 files and 8,000 rows the reader
requested 323,528 bytes instead of 332,344. Reading whole pages
still requested 577,536 bytes.

Both builds agreed on 618 commands, including 131 table IDs,
one refusal and 198 truncated files. A further 24 Stata cases
checked both sides of the 2 MiB and 65,536 record limits across
releases 117 to 119. The [independent readers](scripts/crosscheck.py)
agreed on all 3,168,469 cells across 271 files. [Comparison
rounds](scripts/check-diff.py) 7300 to 7307 checked 224 pairs and
restored 448 versions and 32 damaged files exactly. The [damage
tests](dvn-cli/tests/damaged/mod.rs) passed seeds 1000 through 2999.
All 299 previous Windows core tests remain, including five ignored
cases. Two new tests cover short reads and the SAS byte count.

### Retry a failed pack transfer on the same store

**2026-12-30.** After a bad final chunk, the open store still
reported a chunk from the deleted pack as present. [Pack transfer](dvn-core/src/pack/transfer.rs)
now tracks the packs added by each transfer and drops their entries
and open files on failure. Tests retry local and streamed transfers on
the same store in both pack formats. They read the previous and new
bytes and check that a failed repair leaves the original readable
even when the replacement has the same pack ID.

### Protect live objects when the filename changes case

**2026-12-30.** In three Windows repositories, changing an ID in
a filename to uppercase made `gc` remove the current state, pack
or pack index. Each passed `verify` before cleanup and failed after.
[Garbage collection](dvn-core/src/maintenance.rs) and [state
pruning](dvn-core/src/repo/refs.rs) now compare decoded IDs.
The [regression test](dvn-cli/tests/workflow/project.rs) also
checks the preceding state survives publication and is collected
later. Eight Windows cases across both chunk profiles and two
spellings kept unrelated files, removed three stale objects each
and restored all 24 versions exactly. Four cases also exercised the
documented rename from `.rdv` to `.dvn`.

### Protect destinations without exclusive rename

**2026-12-30.** Under a simulated `ENOSYS` on Linux, a file
created after the old fallback's existence check was overwritten.
[File publication](dvn-core/src/format/rename.rs) can now claim
the new name with a hard link. [Checkout and recovery](docs/engineering.md#recovery-across-filesystems)
refuse a move if the filesystem cannot rename exclusively.
Across 1,600 competing creations on ext4 and tmpfs each winner
kept its bytes. All 13 interruptions across volumes passed.
[Tests](dvn-cli/tests/workflow/recovery.rs) interrupt pack publication
and retry a refused checkout. Both chunk profiles rejected four
forms of damage to an interrupted pack. After `gc` removed both
names, each retry restored the original bytes.

### Select paths for diff without repeating the full scan

**2026-12-30.** [Diff](dvn-core/src/diff/select.rs) looks up paths
in both versions and the conflict map. A [staged comparison of
2,048 names](benchmarks/checkout.md#compare-selected-paths-in-the-index)
fell from 117 to 51 ms with the same peak working set. Both builds
agreed on 288 text and JSON reports including 128 refusals.
The [conflict test](dvn-cli/tests/merge/history.rs) checks an
overlapping selection and a late error. With the same working
files, 48 path lists and counts agreed with Git 2.45.2. The
[compatibility notes](docs/git-compatibility.md#what-changed)
explain the different working copies after a delete/modify conflict.

### Resolve the index once per working file restore

**2026-12-30.** [Restore](dvn-core/src/checkout/restore.rs) borrows
the index when it is already the source. [One unchanged file](benchmarks/checkout.md#reuse-the-index-as-the-restore-source)
fell from 65 to 58 ms and 1.65 to 1.32 MiB read. Explicit sources
were unchanged. A [named version](dvn-core/src/lock_tests/tags.rs)
can still override `:index` without disturbing the staged bytes.
Both builds agreed on all 128 commands including saved state IDs,
and on 156 damage cases and their retries. Six conflict and abort
checkpoints agreed with Git 2.45.2.

### Avoid publishing an unchanged restore

**2026-12-30.** [Checkout](dvn-core/src/checkout.rs) checks the
entire proposed state before skipping publication. [Restoring one
file](benchmarks/checkout.md#restore-unchanged-files) fell from 73
to 64 ms and saved 0.34 MiB of writes. A replacement still took
about 77 ms. Both builds agreed across 128 commands, including 76
refusals. Eight skipped generations differed only in the counter
and its checksum. Across 156 damaged index and manifest cases,
both refused the same 18 and every retry succeeded after repair.
Thirteen checkpoints agreed with Git 2.45.2, including conflict
resolution and abort. Tests interrupt [an unchanged restore and
an index update](dvn-cli/tests/workflow/recovery.rs)
and check [a pending amendment](dvn-core/src/tests/intent.rs).

### Share ordered path selection with working files

**2026-12-30.** [Restore](dvn-core/src/checkout/restore.rs),
[add and partial stash](dvn-core/src/index/add.rs) and [unmerged
paths](dvn-core/src/merge.rs) share the ordered path lookup.
For [2,048 names among 8,192 files](benchmarks/checkout.md#select-working-files-for-restore-and-add),
restore fell from 996 to 930 ms and add from 1,566 to 1,462 ms.
The timing ranges overlapped for one file and for a folder.
Both builds agreed on output, staged changes, state IDs and working
bytes across 120 commands including 67 refusals. Add used the same
physical files to keep the index hints identical. Eight checkpoints
agreed with Git 2.45.2, including a partial stash with a staged
deletion. The [regression test](dvn-cli/tests/index/restore.rs)
covers overlapping arguments, ignored files and missing paths.

### Select staged paths without scanning every name per argument

**2026-12-30.** [Pathspecs](dvn-core/src/paths.rs) look up exact
names and use ordered ranges for folders. [Index operations](dvn-core/src/index.rs)
share the lookup. Restoring [2,048 names among 8,192 files](benchmarks/checkout.md#restore-many-paths-in-the-index)
fell from 403 to 50 ms. One name took 46 ms. Across 90 restores,
resets and removals both builds agreed on state IDs, output and
working bytes, including 40 refusals. A [full scan](dvn-core/src/tests.rs)
agreed in 2,816 selections. Five staged restores agreed with Git
2.45.2. The [restore tests](dvn-cli/tests/index/restore.rs) include
overlapping arguments and a late refusal.

### Resolve the trees for a path restore once

**2026-12-30.** [Restore](dvn-core/src/checkout/restore.rs) shares
the resolved target with path selection. [Checkout](dvn-core/src/checkout/preflight.rs)
validates each name against its existing base tree. For [1,200
staged deletions](benchmarks/checkout.md#restore-paths-already-staged-for-deletion),
reads fell from 70.42 to 0.12 MiB and time from 1,352 to 230 ms.
One path still took about 21 ms. Across 75 commands both builds
agreed on output, saved state and working files, including 50
refusals. A [retry test](dvn-cli/tests/index/restore.rs) checks the
untracked replacement and both copies of an unrelated edit.
The [Git comparison](docs/git-compatibility.md#what-changed) records
when a path exists only in the current commit.

### Compare each change once when planning a rebase

**2026-12-30.** [Commit selection](dvn-core/src/sequence/rebase/order.rs)
reuses verified revisions and the bounded tree cache. It indexes
the smaller side and excludes every matching change. [Planning
both ways](benchmarks/rebase.md#compare-changes-on-two-branches)
fell from 1,468 to 460 ms and 1,151 to 367 ms. Peak memory rose
about 0.6 MiB. Straight history fell from 507 to 390 ms.
All 768 combinations of repeated changes and branch sizes agreed
with a direct comparison. Git 2.45.2 agreed on four plans.
Both builds rejected the same 23 of 40 damaged object cases
before the editor and agreed on the final retry.

### Publish merges and picks through one checkout path

**2026-12-30.** [Checkout](dvn-core/src/checkout.rs) now takes
the whole tree or a list of paths. An empty list touches no files.
Merge, pick, abort and stash share the same state transition with
or without working files to replace. A [merge of the same change](dvn-cli/tests/merge/history.rs)
kept both parents. Skipping or aborting an [empty pick](dvn-cli/tests/later/replay.rs)
left the unrelated edit intact. Git 2.45.2 and both dvn builds
agreed on files, status, branch and history in all three cases.
The two dvn builds recorded the same reflog actions.

### Advance the sequencer without copying the remaining plan

**2026-12-30.** [Replay](dvn-core/src/sequence.rs) walks the plan
by position, copies the remainder only when saving state and keeps
the same tree across skips. [Skipping 4,096 changes](benchmarks/rebase.md#skip-changes-during-a-rebase)
fell from 3,388 to 2,856 ms. Four skips still took 55 ms. The
[interactive test](dvn-cli/tests/later/interactive.rs) skips two
changes and pauses for an edit before a fixup. Files, status,
branch and history after continue or abort matched Git 2.45.2
with [`--empty=drop`](docs/git-compatibility.md#what-changed).

### Validate the number of steps in a saved sequence

**2026-12-29.** The decoder accepted a sequence with two steps
left and room to count only one. [State validation](dvn-core/src/model.rs)
now checks the total on read and write. The [pinned state test](dvn-core/src/tests/state.rs)
round-trips the largest valid count and rejects the next one.
The decoder also normalizes the instructions once without copying
the list of commit IDs.

### Resolve an interactive rebase plan once

**2026-12-29.** [Rebase planning](dvn-core/src/sequence/rebase.rs)
now searches the offered commit names in sorted order. Rejecting
a repeated pick after [2,048 steps](benchmarks/rebase.md#resolve-an-interactive-rebase-plan)
fell from 829 to 501 ms. Eight steps still took 37 ms. A prefix
must be unique within the plan. Tests check a rejected plan naming
another branch. Git and dvn agreed on files, status, branch and
commit order after continuing or aborting at the first edit.

### Give the rebase editor a private working file

**2026-12-29.** A malformed editor command left commit subjects in
the temporary directory. [The editor](dvn-cli/src/todo.rs) now creates
a unique file and closes it before editing. [Interactive tests](dvn-cli/tests/later/interactive.rs)
cover cleanup and interruption. Five error paths left no temporary
file and kept the branch, working file, status and reflog unchanged.
Git 2.45.2 keeps a rejected plan for editing after checkout. dvn
validates the plan before switching branches.

### Bound temporary storage for multi-column keys

**2026-12-29.** [Parquet and Feather](dvn-core/src/table/lookup/columns.rs)
intersect two bitmaps. A dense window takes 4 KiB instead of 144 KiB.
On [524,288 rows](benchmarks/history.md#intersect-matches-in-a-window)
the dense Parquet lookup fell from 19.70 to 18.17 ms. Sparse runs
overlapped. All 4,096 combinations of three fields over four rows
agreed with a row scan. The old and new builds gave identical answers
on 48 further files and 80 damaged copies. The [reader cross-check](scripts/crosscheck.py)
matched 1,155,628 cells across 44 Parquet and Feather files.

### Check the cost of reading a second Parquet piece

**2026-12-29.** In [ten generated histories](benchmarks/history.md#when-a-parquet-key-spans-pieces),
later key columns occupied additional pieces in 226 of 800 groups.
Earlier fields ruled out 202 of those groups. With a wide year,
the reader used 69.18 MiB under Gear and 43.91 MiB under fixed
chunking. Keep the existing rule against reading ahead. All 50
changes agreed with PyArrow in both text and JSON.

### Keep one plan during a live checkout

**2026-12-29.** [Checkout](dvn-core/src/checkout.rs) now frees
its plan before recovery verifies the journal and returns its paths
for the report. For [2,500 files](benchmarks/checkout.md#memory-during-checkout)
the median peak fell from 15.00 to 14.08 MiB. Both builds read
3.31 MiB and wrote 1.15 MiB. The reports and restored bytes agreed.
Five files still took 32 ms. A test checks the order of additions,
modifications and removals and an immediate second checkout.

### Give the checkout journal one owner

**2026-12-29.** [Journal tests](dvn-core/src/checkout/journal.rs)
pin J and W bytes and protect backup names. Reusing the verified
changes on open cut reads of a [100,000-path journal](benchmarks/checkout.md#reading-history-during-an-interrupted-checkout)
from 9.54 to 4.77 MiB and time from 149 to 80 ms. Without a journal
both builds took 9.5 ms. All 13 [two-volume interruptions](docs/engineering.md#recovery-across-filesystems)
kept the expected files and cleaned up both stages.

### Protect independently created files during recovery

**2026-12-29.** An identical file disappeared after a stop at
`plan`, between backup and installation, and on retry after a
partial rollback. [Recovery](dvn-core/src/checkout/recover.rs) now
checks preparation and reverses installation into staging. The
[16 recovery tests](dvn-cli/tests/workflow/recovery.rs) passed on
NTFS, ext4 and tmpfs, including crashes during withdrawal. Staged
checkout restored the same bytes and index state as Git. Earlier
journals lack evidence of unfinished preparation.

### Bound a short keyed listing

**2026-12-29.** [Row positions](dvn-core/src/table/diff/keyed/positions.rs)
now use gaps for additions and retain only the earliest removals
that can be shown. A worker asking for changes 2 to 4 kept 10,000
matches. [Four suffice](dvn-core/src/list.rs). The [three-row listing](benchmarks/keys.md#short-listings)
fell from 299 to 276 ms and now fits on a 19 MiB volume. Both builds
agreed on 576 comparisons. Deep offsets still use the full sort.

### Check IPAC records while following a key

**2026-12-29.** A [forward-only reader](dvn-core/src/table/ipac/tests.rs)
checks each record once, including errors and duplicates after a match.
Across three revisions of 500,001 rows the [single pass](benchmarks/history.md#a-single-pass-over-ipac-records)
cut median lookup time from 478 to 257 ms and process reads from
4.79 to 2.40 MiB with the same three changes in text and JSON.
On a sparse NTFS file over 1 GiB, both limits and a range starting
at row 257 returned bounded previews without claiming a row count.

### Reuse Parquet keys beside changed columns

**2026-12-29.** An edit next to a two-column key repeated nine
[reader requests](dvn-core/src/table/parquet_rows/tests/groups.rs).
One now suffices when the piece containing the first column also
holds the other key columns. The [benchmark](benchmarks/history.md#two-key-columns-in-one-piece)
fell from 164 to 67 ms. Both builds took 84 ms with a wide second
column. Check actual byte traffic before extending this across
pieces. A miss on the first field should never fetch another piece.

### Read fixed-width IPAC tables without changing earlier IDs

**2026-12-29.** Captions containing bars could gain or lose a
[table ID](FORMAT.md#table-ids). Swapping units and missing markers
could preserve that ID while changing the meaning of `null`.
The [IPAC reader](dvn-core/src/table/ipac.rs) uses aligned headers
and spaces at field boundaries for display, comparison and history.
The ID request tries the original delimited interpretation first
and identifies it in a note. Across 324 files with two captions,
comments, quotes, bars and different endings, all 180 prior IDs
matched the previous executable and the other 144 gained IDs.
Every displayed row agreed with Astropy. The [independent check](scripts/reader_checks/text.py)
also compared 128 typed cells and detected all 48 mutations.

[CLI tests](dvn-cli/tests/tables/ipac.rs) cover the colliding IDs,
both storage profiles, merges, a deletion, a missing marker, damage,
duplicates and exact restoration. [Reader tests](dvn-core/src/table/ipac/tests.rs)
split records at every byte. A [preview](dvn-core/src/peek/tests.rs)
of a logical file over 1 GiB stops inside the first MiB.

### Read delimited records once during key lookup

**2026-12-29.** The [record reader](dvn-core/src/table/csv/lines.rs)
keeps the header for the scan and counts physical lines while finding
records. A lookup no longer builds a seek index. [Tests](dvn-core/src/table/csv/tests.rs)
check the bytes requested, backward seeks and late errors. Splitting
a UTF-8 byte order mark could end a quoted record early. All splits
now agree. Two builds gave identical answers for all 480 table ID,
keyed diff and history checks on 160 files, including errors.
[Timings](benchmarks/history.md#a-single-pass-over-delimited-rows) overlap.

### Reuse the Parquet columns that ruled out a match

**2026-12-29.** A [three-field lookup](dvn-core/src/table/parquet_rows/tests/groups.rs)
repeated 18 reads after only the venue changed. It now needs none
when the firm and year already rule out the group. The search keeps
a fixed number of digests even for wide keys. Tests cover moved
groups, changes across windows, failed reads, eviction and duplicates.
In [ten revisions](benchmarks/history.md#when-two-fields-rule-out-a-group)
the median fell from 172 to 150 ms and reads from 69.12 to 60.59 MiB.
The 16-field control took about 94 ms in both builds.

### Isolate writes and share readers

**2026-12-29.** [Retry tests](dvn-core/src/tests/intent.rs) reproduce a
lost parent, a stale reflog message and limits left by a callback. After
an injected sync error the next commit kept the published amendment.
Row history now checks one exact historical file. The [probe](dvn-core/src/table/probe.rs)
agreed on disk and in both storage profiles for eight HDF5 cases.
The [reader contracts](dvn-core/src/table/reader.rs) separate schema,
decoding, coverage and row access. The [tree walk](dvn-core/src/model/changes.rs)
matched direct counts on 6,561 tree pairs and cut the median for
100,000 files from 29.9 to 1.0 ms on Windows.

The first probe read 4.75 MiB for one sparse CSV edit. Reusing an
unchanged prefix and the delimiter sample passed the original
[4 MiB read limit](dvn-core/src/tests.rs) on Windows and Linux.

### Compare rows by position or by key

**2026-12-29.** [Sorted runs](dvn-core/src/table/diff/keyed/runs.rs)
cut [one million rows per side](benchmarks/keys.md) at 32 MiB from
1.83 to 0.77 s. Both interruption and a [full volume](scripts/check-pair-space.py)
left the inputs intact. A retry found the expected changes. The
[reader checks](scripts/crosscheck.py) agreed on all 3,168,469 cells
in 271 files and detected 6,763 mutations. [Paired comparisons](scripts/check-diff.py)
verified 498 changed rows, 224 exact restores and 16 damaged files.

### Reuse a Parquet lookup when the first field rules out a group

**2026-12-29.** When the first field ruled out a match, the
[reader test](dvn-core/src/table/parquet_rows/tests/groups.rs)
went from nine page requests to zero. In [ten histories](benchmarks/history.md#when-the-first-field-rules-out-a-group)
both builds matched all 50 changes checked with PyArrow. The 36
three-column queries matched all 75 transitions. A repeated key
at either end still identified the offending commit.

The [benchmark](scripts/observation-bench.py) now checks that each
commit creates a revision. With 74,917 rows a local edit had been
overwritten by the value under observation, producing one revision
instead of two. The edit now always targets a different row. All
benchmark modes passed.

Rebuilding a stale standalone Windows test target restored all 264
tests including the six group tests. The workspace passed 750 tests
on Windows. Under WSL2, 144 table and command tests passed.

### Check a literal quote before a separator

**2026-12-29.** With the header `id,width,item`, changing
`1,6",desk` to `1,6",chair` gave zero matches for
`diff --changed-in item`. The keyed diff fell back to bytes and
history rejected the file. The [field splitter](dvn-core/src/rows/delimited.rs)
now shares the record reader's rule for opening quotes. Retry only
if the original fields have the wrong count and a quote is left open.
Accept the second split only if the width matches and the quotes
close. The [table ID test](dvn-cli/tests/ident/mod.rs) fixes the
existing ID for paired quotes in `1,a"b,c"d,first`.

Across four separators and two line endings, the [command test](dvn-cli/tests/reproduce/mod.rs)
and a generated check covered plain, escaped, paired and incomplete
fields. The latter corrected 16 displays, left the other 64 intact,
and preserved 32 table IDs and 48 refusals. All 72 diffs, 24 histories,
eight duplicate reports and 40 byte-for-byte restores matched the
expected results. On a [300,000-row history](benchmarks/history.md#a-quote-inside-a-measurement)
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

The [line counter](dvn-core/src/peek/lines.rs) now uses the same
byte counter as the CSV reader. For `show --json --limit 2` on the
two files and an equally sized CSV, median times fell from 37, 37
and 39 ms to 21 ms each over nine alternating runs after warm-up.
Both builds gave identical output and read 65.10 MiB per file.
For a file just over 1 GiB, the same preview read only 256 KiB
and omitted the line count. Replacing the last separator with a
digit gave the same preview. A header alone cannot prove that
every record has unambiguous boundaries.

### Check encoded Parquet pages after a piece changes

**2026-12-29.** A [local experiment](benchmarks/history.md#checking-the-encoded-pages-after-a-miss)
checked the encoded key columns after a miss in the manifest cache.
The two builds agreed with PyArrow on all 30 changes. When a
neighbouring column was rewritten, the second check cut the lookup
from 398 to 274 ms. With a wide second key, reads rose from
69.18 to 90.98 MiB. The extra check would also make a search
depend on pages it can skip today. The reader keeps the original
piece check.

### Keep record boundaries separate from table identity

**2026-12-29.** In a file containing `1,6"` followed by `2,8 mm`,
`show` displayed both rows. A search for `id=2` reported
`not-a-table`. The [single-file reader](dvn-core/src/table/csv/single.rs)
had applied the legacy quote rules for `t1` to every lookup in a
text file. It now uses the record reader for history. The
[table walker](dvn-core/src/table/csv/side.rs) handles seeking and
presenting the validated rows. The [scanner](dvn-core/src/table/csv.rs)
went from 679 lines to 409.

The [regression test](dvn-cli/tests/reproduce/mod.rs) follows a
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

### Reuse unchanged Parquet key columns across revisions

**2026-12-29.** During one `log --key`, the [reader](dvn-core/src/table/parquet_rows/groups.rs)
identifies complete key columns from their paths, types, codecs,
dictionaries and pages. The [shared cache](dvn-core/src/table/lookup/blocks.rs)
holds only a relative row or a checked absence. It uses the same
allowance and expiry as fixed rows. Display values always come from
the version being examined.

The [moved and repeated group test](dvn-core/src/table/parquet_rows/tests/groups.rs)
went from 108 page reads after the first lookup to zero. The second
copy still reported a duplicate and the next clean version found the
right row. Other tests cover a changed key, different interpretations
of identical integers, equal-length chunks in one piece, limited space
and a damaged page on two successive searches.

In the [16-revision benchmark](benchmarks/history.md#unchanged-key-columns-in-parquet)
with 524,288 rows per version, both builds returned all seven changes.
For local edits, median time fell from 400 to 94 ms with default
pieces and from 510 to 219 ms with fixed pieces. Whole-column rewrites
had overlapping times and identical median reads. The 36 three-column
queries below still returned 75 changes. Eight more queries for the
last row and an absent key matched all 34 expected changes across
the four benchmark histories. On Ubuntu 26.04 under WSL2,
129 table tests and 11 command tests passed, with two ignored.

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

### Search key columns in Feather

**2026-12-29.** The [column matcher](dvn-core/src/table/lookup/columns.rs)
intersects rows in key order for both Feather and Parquet. The
[Feather reader](dvn-core/src/table/feather/key.rs) searches the
key fields directly. The [command tests](dvn-cli/tests/feather/mod.rs)
cover the last batch, dictionary values, missing and literal
`null`, large integers, long strings and a duplicate key.

On a [19-column history](benchmarks/history.md#follow-two-columns-in-feather)
with eight revisions of 200,000 rows, the median fell from 485 to
345 ms for one output column and from 849 to 349 ms for all 17.
Both builds read 15.14 MiB and agreed on the values and commits.

Changing the selected columns after a match in the last batch
made the first implementation read that batch twice. The reader now
requests the display columns for the [last batch](benchmarks/history.md#a-match-in-the-last-feather-batch)
if no earlier row matched. For a file of one batch, reads fell
from 27.14 to 15.16 MiB, back to the original amount. The
[test source](dvn-core/src/table/test_data.rs) counts bytes for
both fixed rows and Feather batches.

The same three-column queries used for Parquet below returned all
75 expected changes from Feather. These five files varied the order
of the columns and rows, batch sizes, dictionary encoding and LZ4
and Zstandard compression. The [observation benchmark](scripts/observation-bench.py)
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
scan rejected a valid file as damaged. The [column search](dvn-core/src/table/parquet_rows/key.rs)
now handles single and composite keys and leaves the other columns
compressed until a unique row is known. The [tests](dvn-core/src/table/parquet_rows/tests/keys.rs)
cover leading zeros, missing fields, nested keys, unrelated damaged
pages and duplicates across row groups.

On a 24,000-row history, a row-by-row reference and the column
search agreed with PyArrow on all five changes across six versions.
Both caught a duplicate at either end even after a later commit
removed it. On the [wider benchmark](benchmarks/history.md#follow-two-columns-in-parquet)
with 200,000 rows and eight revisions, the median fell from 405 ms
for the working reference to 164 ms for the column search. The
previous build could not complete the query.

### Follow a key after the cache fills

**2026-12-29.** In the [pressure benchmark](benchmarks/history.md#when-recent-rewrites-fill-the-cache),
40 recent rewrites of a Stata table left no space for the following
40 revisions of local edits. At 32 MiB, all 128 million older rows
were scanned. The [cache](dvn-core/src/table/lookup/blocks/cache.rs)
now reclaims entries between tables when a lookup ran out of room.
It keeps the entries used in the previous two tables so alternating
layouts can still share results. A retired layout or block number is
never reused.

The new lookup skipped 124,051,156 of those older rows. The median
fell from 6.97 to 4.90 seconds on Windows. With local edits alone both
builds took about 1.44 seconds. Full scans and both builds returned
the expected 21 changes. The [reader tests](dvn-core/src/table/diff/tests/keys.rs)
use tiny budgets to force repeated sweeps and check duplicate keys.

### Follow a key when the layout changes

**2026-12-29.** The [query](dvn-core/src/table/lookup.rs) resolves
names and reads the selected values in each revision. The
[key scan](dvn-core/src/table/lookup/key.rs) checks spelling and
uniqueness. The [block cache](dvn-core/src/table/lookup/blocks.rs)
keeps matches and misses for each layout within one search. A row
that crosses a boundary can have several known continuations. A row
spanning three pieces requires a scan of just that row.

The [reader tests](dvn-core/src/table/diff/tests/keys.rs) compare 288
lookups with full scans across rotations, changed offsets, reordered
columns, missing keys and duplicates. They also check byte order and
count reads when an earlier layout or neighbouring piece returns.
The [Stata benchmark](scripts/observation-bench.py) checks which
commit introduced each duplicate, at either end of the table.

At 32 MiB on Windows, alternating the column order across 100 revisions
of three million rows gave the same 26 changes as full scans. The
median fell from 8.73 to 1.47 seconds, with 10,527 of 11,165 blocks
reused. With stable columns both builds read 37.43 MiB and took
about 0.82 seconds. A separate eight-revision check at 100 million
rows skipped 598.9 million of 800 million row comparisons and found
all five changes. See the [measurements](benchmarks/history.md#moving-rows-and-changing-column-order).

In a clone of the larger table, full scans and cached lookups both
identified the commit with a duplicate at row 1 or 100,000,000 even
after the next commit removed it. The Windows workspace passed 728
tests, including four new ones, with nine ignored. All 2,205 public
declarations matched.
The independent checks agreed on 3,168,141 cells and detected all
6,675 changes to reference values. Clippy and formatting passed.

### Separate reference updates from object transfer

**2026-12-29.** [Push](dvn-core/src/remote/push.rs) decides which names
need sending from the advertised branches and tags. The
[receiver](dvn-core/src/remote/accept.rs) checks those names again under
its lock and checks ancestry once it has the commits.
[Fetch](dvn-core/src/remote/fetch.rs) selects tracking updates and prunes
only the requested remote. Both directions share [object discovery](dvn-core/src/remote/receive/plan.rs),
[chunk verification](dvn-core/src/remote/receive/chunks.rs) and the
[order of writes](dvn-core/src/remote/receive.rs). The main push, fetch
and receive functions went from 195, 146 and 184 lines to 64, 51 and
49 respectively, including documentation.

The [loopback HTTP tests](dvn-cli/tests/remote/web/transfer.rs) count
requests to the built server. An unchanged push with `-u` went from
three requests to one and still set the upstream. A forced push with
a tag named `Review` and a remote branch named `review` went from
seven requests to one. Both stopped after reading the advertisement.
A new tag still travelled when the branch was already up to date.

In the [Git merge tests](dvn-cli/tests/reproduce/transfers.rs) a local
transfer stopped on either side of publication. Over HTTP, the server
published the merge and dropped the reply. A second clone fetched all
seven commits and pushed an eighth. The original client's retry failed
with `not-fast-forward`. All three intermediate corrections could be
exported byte for byte. The eighth commit remained on the server and
the first clone kept its Git index and working data.

On Windows the workspace passed 722 tests with nine ignored. The four
new tests passed and all earlier tests were accounted for. The builds
agreed on 42 comparisons of command results and exported files from
the same starting repositories. All 2,205 public declarations and 25
interruption points matched.

### Share the work of comparing two versions

**2026-12-29.** The [diff walk](dvn-core/src/diff/repository.rs)
now delegates [path selection](dvn-core/src/diff/select.rs),
[working file reads](dvn-core/src/diff/working.rs) and
[reporting a pair](dvn-core/src/diff/pair.rs). The CPU and CUDA
scanners share the [test for reusing an old cut](dvn-core/src/reuse/prior.rs).
The [table summary](dvn-core/src/table/diff/summary.rs) and
[row listing](dvn-core/src/table/diff/listing.rs) share one column
selection. SPSS separates [dictionary records](dvn-core/src/table/spss/dictionary.rs)
from [row layout](dvn-core/src/table/spss/dictionary/layout.rs).

The [stash](dvn-core/src/stash.rs) uses the exact paths and trees
prepared by [add](dvn-core/src/index/add.rs). Before this change a
quoted pattern failed even when Git stashed the matching files. The
[regression test](dvn-cli/tests/later/stash.rs) restores the staged
and working copies separately while leaving other edits alone.
[Merge tests](dvn-cli/tests/merge/history.rs) cover a folder, overlapping
patterns and an edited conflict. The latter used to count two files
with only one compared.

On Windows, a [single walk of two trees](dvn-core/src/model/changes.rs)
replaced repeated sets of path names in merge, replay, stash, checkout,
index comparisons and changed-path filters. It agreed with direct
lookups for all 6,561 pairs of four-path trees with two possible IDs
or no file per path. With 100 changes in 100,000 paths the median
time to collect their names fell from 25.06 to 0.94 ms over 11 runs.
This measures just the in-memory walk.

For [working diffs](dvn-core/src/diff/tests.rs), the probe committed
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

### Split the large modules by operation

**2026-12-29.** At the start of the review, 46 Rust files and one
Python script reached 700 lines. Of those, 28 exceeded 1,000 lines.
After formatting, the largest Rust file has 690 lines and the largest
Python file has 447. The split added 150 Rust files and 12 Python
files. Across both languages the total grew by 2,667 lines. See the
[map of responsibilities](docs/engineering.md#where-to-make-a-change).

| Work | Evidence from the Windows checkout |
|---|---|
| Share the [status scan](dvn-core/src/repo/status.rs) between standalone and Git-linked repositories. | Quick and exact checks agreed. In 11 repository states, 132 comparisons matched the previous build, including unmerged paths and files changed back after staging. |
| Separate pack lookup, encoding, writes and repair. Split transport and Git operations. | Both builds took turns writing the same repositories. All 70 output checks and 76 byte comparisons passed. All 648 log comparisons matched. |
| Separate row matching, comparison, display and format readers. Split the [independent checks](scripts/reader_checks) by format. | Both reader reports agreed on 3,168,141 cells in 263 files, none unread. All 6,675 artificial changes were detected. Four rounds of paired checks restored 208 versions and eight damaged files. |
| Group tests by operation under the same test binaries. | All 722 test names and outcomes matched after accounting for module paths and repeated names. The workspace passed 713 tests and ignored nine. The 100 public Rust documentation pages retained the same declarations. |

### Follow a change through a merge

**2026-12-29.** [History simplification](dvn-core/src/history/simplify.rs)
chooses which parents to follow. The [log](dvn-core/src/history/log.rs)
keeps the recorded parents and counts changes against the first one.
In the [history tests](dvn-core/src/history/tests.rs) a merge takes one
row from each parent and changes a third. Only the third row credits
the merge, with or without a commit graph.

Passing the root path from `Repo::pathspec` to `Repo::log` returned
only one of 44 commits after indexing. The root has no entry in the
changed-path filter. Comparing its trees now finds all 44 in both
cases. On Windows, 12 path and range selections agreed with Git.
Across 648 CLI runs before and after indexing, exit codes and both
output streams matched the previous build.

### Select paths before preparing the index

**2026-12-29.** [Selection for add and stash](dvn-core/src/index/add.rs)
applies the same ignore rules to files, folders and patterns. Two of
five staging comparisons with Git differed when forcing a folder.
All five now agree. The [folder test](dvn-cli/tests/index/mod.rs)
checks that repeating `dvn add -f -- data` includes ignored files
under `data` and leaves an ignored file outside it alone. Eight extra
[mixed runs](dvn-cli/tests/mixed/mod.rs) of 90 Git and dvn actions
each passed on Windows with `DVN_MIXED=1008-1015`.

### Separate preparation from publication

**2026-12-29.** [Commit](dvn-core/src/repo/commit.rs) and
[staging](dvn-core/src/index/add.rs) share [snapshot storage](dvn-core/src/repo/snapshot.rs).
Staging now prepares the next index without replacing the live one.
In the [callback test](dvn-core/src/tests.rs) the old code retained a
second tracked path in memory when the caller caught a panic during
`add`. The new code left the entire state unchanged and the same
handle committed only the original file. The
[path commit test](dvn-cli/tests/index/mod.rs) stops just
before and after publishing `HEAD` with another file staged and edited.

[Checkout preflight](dvn-core/src/checkout/preflight.rs) checks every
path before [installation](dvn-core/src/checkout.rs) opens a transaction.
A conflict on the last path leaves both working files and the staged
bytes intact. The [recovery tests](dvn-cli/tests/workflow/recovery.rs) stop a
two-file restore at nine points and run recovery twice.

On Windows, builds from before and after the refactor alternated writes
to the same repository, once with each build going first. All 70 output
comparisons agreed and 76 exports matched the expected bytes, including
an empty file and an edited binary file just over 4 MiB. Eight
extra [mixed Git and dvn runs](dvn-cli/tests/mixed/mod.rs) passed with
`DVN_MIXED=1000-1007`. See [where a write takes effect](docs/engineering.md#where-a-write-takes-effect).

### Separate command dispatch from repository access

**2026-12-29.** The 1,515-line `execute` in the CLI made lock and Git
history decisions separately from the code that used them. The
[dispatcher](dvn-cli/src/command/mod.rs) now routes all 36 variants
to [handlers grouped by operation](docs/engineering.md#where-a-command-belongs).
In local comparisons, exit codes and both output streams matched in 329
argument and help cases and 150 repository cases. The
[shared-lock regression](dvn-cli/tests/workflow/recovery.rs) exercises 13
operations with another reader present.

### Follow one value through a long history

**2026-12-29.** The [benchmark](benchmarks/history.md) checks eight
changes to `gvkey=001004,fyear=2020` in a Stata table, in the original
and a fresh clone. With sparse edits to three million rows over 24
revisions, reusing [key lookups](dvn-core/src/table/lookup/blocks.rs) cut the
median from 1,041 to 106 ms. The longest history in that run had 100,000
rows and 100 revisions. Rewrites still require a scan. The
[reader tests](dvn-core/src/table/diff/tests/keys.rs) count bytes and exercise
repeated pieces, split rows and changed layouts. The
[CLI test](dvn-cli/tests/tables/stata.rs) requires `duplicate-key` with
either the first or last piece unchanged. A separate correctness run
on 300,000 rows and 24 revisions moved rows, reversed column order
and removed and reinserted the key. Both builds returned the eight
expected changes and rejected a duplicate in the original and clone.
The [layout tests](#follow-a-key-when-the-layout-changes) extend
these measurements to scattered edits.

### Recover a merge in a fresh clone

**2026-12-29.** The [Git reproduction test](dvn-cli/tests/reproduce/transfers.rs)
stops local push and fetch on either side of publishing the new HEAD.
After recovery and retry the clone has all seven commits and their
parent links. It restores the three intermediate saves, including the
reversal, and the exact files named by `dvn.lock`. Fetch leaves the
Git index, unstaged code and an independent data edit alone. A final
fetch transfers zero bytes. The [HTTP case](#separate-reference-updates-from-object-transfer)
also checks for another writer between publication and retry.

### Read or write while a restore is in progress

**2026-12-29.** On Windows build 26300 and local NTFS the
[overlap test](dvn-cli/tests/workflow/recovery.rs) pauses a two-file revert
after the first replacement and on each side of publishing HEAD.
Both a reader and a second writer with zero wait get `repository-busy`.
Recovery preserves an intervening edit, stopping for it to be moved
aside if rollback needs that path. Repeating recovery leaves the same
files.

Under Ubuntu 26.04 on WSL2, all 13 recovery tests passed three
times each on ext4 and tmpfs. Set `TMPDIR` to a directory on the
filesystem under test and run
`cargo test --locked --workspace --test workflow recovery::`.
The nine focused key lookup tests also passed on Linux.

### Fixed-length Parquet columns

**2026-12-29.** The existing reader compares fixed-length byte arrays.
A missing value is null. At the tested widths of 2, 7 and 16 bytes,
zero bytes, spaces and non-UTF-8 bytes are values. The
[paired checks](scripts/check-diff.py) compare PyArrow values with dvn,
damage a page and confirm that dvn leaves the change count unknown. They
check file IDs and restore the damaged bytes with `--memory 32MiB`.
Plain text without a schema is a separate question above.

### Lists within Parquet lists

**2026-12-29.** The [reader](dvn-core/src/table/parquet_rows/nested.rs)
now distinguishes a missing list, `[]`, `[null]`, `[[]]` and `[[null]]`.
[PyArrow comparisons](scripts/reader_checks/arrow.py) checked both page versions,
up to three list levels, small pages and fixed-size pairs. The
[paired checks](scripts/check-diff.py) verify row and column counts,
values, damaged pages, IDs and restoration as for fixed-length bytes.
The [regression test](dvn-cli/tests/tables/parquet.rs) changes one value after
an empty inner list. The [damage tests](dvn-cli/tests/damaged/mod.rs)
included this fixture in 2,000 cases per input (`DVN_DAMAGED=1000-3000`).
Lists of records are covered below.

### Read Parquet lists of records

**2026-12-29.** The [schema](dvn-core/src/table/parquet_rows/shape.rs)
identifies the level at which each list exists and the level at which
the record is present. [Row assembly](dvn-core/src/table/parquet_rows/nested.rs)
preserves the difference between a missing list, `[]`, `[null]` and
`[{"n":null}]`. The [regression tests](dvn-core/src/table/parquet_rows/tests/records.rs)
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
rows. The [schema](dvn-core/src/table/parquet_rows/shape.rs)
now records each list and member in order. A repetition keeps
the enclosing record open. A missing record, `{"n":null}`,
`{"n":[]}` and `{"n":[null]}` remain distinct. The
[paired check](scripts/check-diff.py) now reports all six changes.
The [reader tests](dvn-core/src/table/parquet_rows/tests/records.rs)
also reject attempts to continue an empty list.

Across 12 nesting patterns, two page versions, two scalar types
and plain and dictionary encodings, all 107,232 rows in 96 files
agreed with PyArrow. A separate three-column key check compared
36 queries with direct selection from five shuffled versions of
33,519 rows. All 75 changes matched, including changes to the list
inside a record.

The [independent readers](scripts/reader_checks/arrow.py) agreed on
3,168,341 cells across 263 files, with none unread and all 6,715
injected changes detected. Four paired rounds covered 112 pairs,
498 changed rows, 224 exact restores and 16 damaged files restored.

## Continuing the work

When an item advances, add a short note under it with the date, what was
tested, a link to the evidence and the next unresolved question. Move
finished work out of the queue once its tests and results have a permanent
home. Keep release notes in [CHANGELOG.md](CHANGELOG.md).
