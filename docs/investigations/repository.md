# Repository operations

[Engineering roadmap](../../ROADMAP.md)

## Checkout and recovery

### Recover additions across versions

**2026-12-30.** Repeated the [16 Windows cases](review-2026-12-30.md#interrupted-checkout)
using `status --short` followed by `recover`. The new reader left all
four legacy additions in place, including the one actually installed.
With a new writer it kept all three independent edits and rolled back
the installation. The old reader exited 4 twice on each new A journal,
leaving the working path and journal intact for the new reader.
The old-to-old control still removed the matching edit at `plan`.
All HEADs and exported bytes matched and `fsck` passed after recovery.

The [legacy cases](../../dvn-core/src/checkout/journal.rs) build J and W
records independently, including a stage beside the working file,
and check the index and an unstaged edit after two opens. The
[CLI cases](../../dvn-cli/tests/workflow/recovery.rs) cover missing
preparation evidence, withdrawal and publication. All 19 Windows and
21 Linux recovery cases passed. The separate [Linux mount test](../../dvn-cli/tests/workflow.rs)
also passed on ext4 with a tmpfs mounted below the working directory.
Run it with `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="unshare -Ur --"`
on x86-64 Linux where unprivileged user namespaces are available.
The test now commits tracked edits with `-a` and stops an addition at
`plan`, `prepared` and `install-0` on the second filesystem.

**0.10 review.** Repeated the 16 Windows cases with test builds
writing the journals and executables from the 0.8.0 and 0.9.0 wheels
reopening them. Before starting checkout of `a`, stage `staged` in
`b` and write `edited` over it. After recovery check the working bytes,
then run `dvn restore -- b` and compare the staged bytes. Both versions
of `b` survived in every case. The old reader still lost the matching
addition in the old-to-old control. The 0.9.0 reader kept it.

The [CLI tests](../../dvn-cli/tests/workflow/recovery.rs) now check
both edits during recovery with and without the preparation marker,
after a matching independent addition, and after interruption during
withdrawal. All 19 Windows and 21 Linux recovery tests passed, along
with the separate Linux mount test.

**2026-12-30.** Stopped an addition at `plan`, wrote the intended
bytes independently and put a nonempty `prepared` file in the
transaction directory. Before the fix, recovery removed the working
file. The [regression test](../../dvn-cli/tests/workflow/recovery.rs)
now checks that a nonempty file, a directory and, on Unix, both
live and dangling links stop recovery with HEAD, journal and working
file intact. Removing the invalid marker lets recovery finish with
both edits to `b` intact. All 20 Windows and 22 Linux recovery tests
passed, as did the separate ext4 and tmpfs test.

Repeated the damaged marker case with both `status` and `recover`
as the first command. The published Windows 0.9.0 wheel removed
the independent file both times. The new Windows package exited 4
with `damaged-data` both times. After setting the invalid marker
aside and recovering, the independent file and both edits to `b`
survived. All four repositories passed `fsck`.

A further Windows run used the 0.8.0 and current test writers with
three readers each, the published 0.8.0 and 0.9.0 executables and
the newly built package. The four legacy cases and five current
cases (including `prepared`) gave 27 combinations. The candidate
kept all ambiguous legacy additions and withdrew only the installed
current addition. The old-to-old `plan` control still lost the
matching file. In all five refusals by 0.8.0 the candidate could
finish recovery. HEAD, the separate staged and working edits and
the original export matched in all 27 cases. All passed `fsck`.

**2026-12-30.** In the [Linux mount test](../../dvn-cli/tests/workflow.rs),
hid the tmpfs under an empty directory on ext4 after `backup-0`.
Recovery reported success while the only copy of an uncommitted
draft was still in the hidden backup. With the fix, recovery exited
3 and kept its journal at both `backup-0` and `after-head`. Exposing
the original volume and recovering twice restored the draft in the
first case and kept the published file in the second. Deleting a
whole subdirectory on the mounted volume still allowed cleanup.
The [portable test](../../dvn-core/src/checkout/journal.rs) hides
the directory instead. It checks that a reader warns, a writer
stops and both preserve the journal until the draft can be restored.
The initial check distinguished the repository device from an
external device. It missed a second tmpfs mounted over the first.

**2026-12-30.** Recording only the external device still allowed
recovery to report success when a different directory from the
same tmpfs was mounted in its place. The [location record](../../FORMAT.md#state-and-transaction-files)
now includes the inode at the top of that filesystem within the
working tree. At both stops all three substitutions returned exit
3, preserved the independent file and allowed a retry on the
original volume. Deleting the whole subdirectory on the original
tmpfs still allowed cleanup.

For each published Linux x64 reader (0.8.0 and 0.9.0), stopped
the new test writer at `backup-0`, `prepared` and `install-0`
on tmpfs. Both `status` and `recover` returned 4 in all six cases.
The hashes of HEAD, the journal and files on the volume stayed
unchanged. After two recovery attempts with the new build the
draft was back or the installed addition was gone as expected.
Both old readers passed `fsck` after recovery.

**2026-12-30.** Renaming the directory containing the only backup
after `backup-0` still let recovery report success on the correct
mount. The [rollback check](../../dvn-core/src/checkout/recover.rs)
now requires a readable copy under the original path in the commit
or index before dropping this journal. The Linux mount test kept
the journal, found the draft under the moved directory and restored
it after the rename was reversed. An intentionally deleted directory
with committed files still allowed recovery. A separate test damaged
the staged file's manifest. The check failed until the manifest
was restored.

For the other upgrade direction, built the writer from `v0.9.0`
(`2af7340`) with fault injection. Stopped a W replacement and an A
addition on tmpfs at `plan`, `install-0`, `before-head` and `after-head`.
The new Linux build blocked all eight attempts on a substitute tmpfs.
After restoring the original mount, two recovery attempts preserved
HEAD and the expected working file or absence. The independent staged
and working versions of a second file survived. Both builds passed
`fsck`.

**2026-12-30.** Repeated the [mixed-filesystem exercise](../engineering.md#recovery-across-filesystems)
with the updated test build under WSL. Each fresh repository had
one file on ext4 and two on tmpfs. The 12 W cases covered `plan`,
both stages, both backups, both installations, both sides of HEAD
publication, withdrawal of either replacement and an independent
edit blocking rollback. The 16 A cases also covered staging,
installing and withdrawing the addition, and `prepared`.

The first harness tried to rename a draft from tmpfs to ext4 and
got `EXDEV`. Keeping the draft on tmpfs let the test check its
bytes after two recovery attempts. All 28 runs matched the expected
working files and HEAD publication decision. No staging directories
remained. All 84 exports of the first revision matched the original
bytes. Every repository passed `verify` and `fsck`.

Ran the [Linux CI mount step](../../.github/workflows/test.yml)
locally with a private namespace. It selected and passed one test.
With `unshare` unavailable it printed the expected warning.

### Protect destinations without exclusive rename

**2026-12-30.** Under a simulated `ENOSYS` on Linux, a file
created after the old fallback's existence check was overwritten.
[File publication](../../dvn-core/src/format/rename.rs) can now claim
the new name with a hard link. [Checkout and recovery](../../docs/engineering.md#recovery-across-filesystems)
refuse a move if the filesystem cannot rename exclusively.
Across 1,600 competing creations on ext4 and tmpfs each winner
kept its bytes. All 13 interruptions across volumes passed.
[Tests](../../dvn-cli/tests/workflow/recovery.rs) interrupt pack publication
and retry a refused checkout. Both chunk profiles rejected four
forms of damage to an interrupted pack. After `gc` removed both
names, each retry restored the original bytes.

### Resolve the index once per working file restore

**2026-12-30.** [Restore](../../dvn-core/src/checkout/restore.rs) borrows
the index when it is already the source. [One unchanged file](../../benchmarks/checkout.md#reuse-the-index-as-the-restore-source)
fell from 65 to 58 ms and 1.65 to 1.32 MiB read. Explicit sources
were unchanged. A [named version](../../dvn-core/src/lock_tests/tags.rs)
can still override `:index` without disturbing the staged bytes.
Both builds agreed on all 128 commands including saved state IDs,
and on 156 damage cases and their retries. Six conflict and abort
checkpoints agreed with Git 2.45.2.

### Avoid publishing an unchanged restore

**2026-12-30.** [Checkout](../../dvn-core/src/checkout.rs) checks the
entire proposed state before skipping publication. [Restoring one
file](../../benchmarks/checkout.md#restore-unchanged-files) fell from 73
to 64 ms and saved 0.34 MiB of writes. A replacement still took
about 77 ms. Both builds agreed across 128 commands, including 76
refusals. Eight skipped generations differed only in the counter
and its checksum. Across 156 damaged index and manifest cases,
both refused the same 18 and every retry succeeded after repair.
Thirteen checkpoints agreed with Git 2.45.2, including conflict
resolution and abort. Tests interrupt [an unchanged restore and
an index update](../../dvn-cli/tests/workflow/recovery.rs)
and check [a pending amendment](../../dvn-core/src/tests/intent.rs).

### Resolve the trees for a path restore once

**2026-12-30.** [Restore](../../dvn-core/src/checkout/restore.rs) shares
the resolved target with path selection. [Checkout](../../dvn-core/src/checkout/preflight.rs)
validates each name against its existing base tree. For [1,200
staged deletions](../../benchmarks/checkout.md#restore-paths-already-staged-for-deletion),
reads fell from 70.42 to 0.12 MiB and time from 1,352 to 230 ms.
One path still took about 21 ms. Across 75 commands both builds
agreed on output, saved state and working files, including 50
refusals. A [retry test](../../dvn-cli/tests/index/restore.rs) checks the
untracked replacement and both copies of an unrelated edit.
The [Git comparison](../../docs/git-compatibility.md#what-changed) records
when a path exists only in the current commit.

### Keep one plan during a live checkout

**2026-12-29.** [Checkout](../../dvn-core/src/checkout.rs) now frees
its plan before recovery verifies the journal and returns its paths
for the report. For [2,500 files](../../benchmarks/checkout.md#memory-during-checkout)
the median peak fell from 15.00 to 14.08 MiB. Both builds read
3.31 MiB and wrote 1.15 MiB. The reports and restored bytes agreed.
Five files still took 32 ms. A test checks the order of additions,
modifications and removals and an immediate second checkout.

### Give the checkout journal one owner

**2026-12-29.** [Journal tests](../../dvn-core/src/checkout/journal.rs)
pin J and W bytes and protect backup names. Reusing the verified
changes on open cut reads of a [100,000-path journal](../../benchmarks/checkout.md#reading-history-during-an-interrupted-checkout)
from 9.54 to 4.77 MiB and time from 149 to 80 ms. Without a journal
both builds took 9.5 ms. All 13 [two-volume interruptions](../../docs/engineering.md#recovery-across-filesystems)
kept the expected files and cleaned up both stages.

### Protect independently created files during recovery

**2026-12-29.** An identical file disappeared after a stop at
`plan`, between backup and installation, and on retry after a
partial rollback. [Recovery](../../dvn-core/src/checkout/recover.rs) now
checks preparation and reverses installation into staging. The
[16 recovery tests](../../dvn-cli/tests/workflow/recovery.rs) passed on
NTFS, ext4 and tmpfs, including crashes during withdrawal. Staged
checkout restored the same bytes and index state as Git. Earlier
journals lack evidence of unfinished preparation.

### Read or write while a restore is in progress

**2026-12-29.** On Windows build 26300 and local NTFS the
[overlap test](../../dvn-cli/tests/workflow/recovery.rs) pauses a two-file revert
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

**2026-12-30.** The [macOS run at `2af7340`](https://github.com/mgao6767/dvn/actions/runs/52634969981/job/162884323679)
used `df` on `TMPDIR` and `diskutil info` on that device to confirm
APFS. The overlap test passed, including both competing opens and the
edits on either side of publication. The workspace suite also passed
the recovery tests for rollback, withdrawal and external edits.

## Staging and publication

### Save a single changed row

**2026-12-30.** On Windows, NTFS, compare the installed 0.8.0 release
with `cargo build --locked --release -p dvn-cli` at `5641f47`. Use
[the small edit benchmark](../../scripts/small-edit-bench.py) with
both binaries on the same drive. Each trial starts in a fresh directory
on that drive. The files are cached from the initial commit. Four
threads, alternating build and command order, no concurrent builds or
test suites. Times include starting dvn. Read totals come from Windows
`GetProcessIoCounters` and include cached reads and repository metadata.

Generate 50,000 rows using the [table benchmark](../../scripts/table-bench.py).
Change the rate in row 25,000 (zero-based) from 5.25 to 5.75 in the
1,986,023-byte CSV, preserving file size and modification time. Leave
the other files untouched. At 32 MiB the same random bytes are in
one file or split across 128 files. First compare `commit -a` against
`add -- loans.csv` followed by `commit`. Run five times per mode and
build, timing an unchanged `commit -a` before each edit.

| MiB | Other files | Build | Unchanged, ms | Full, ms (range) | Add, ms | Commit staged, ms | Both, ms (range) |
| ---: | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 4 | 1 | 0.8.0 | 52.6 | 96.0 (94–99) | 97.4 | 86.8 | 183.2 (167–218) |
| 4 | 1 | Current | 54.7 | 105.6 (90–113) | 87.0 | 84.2 | 173.1 (162–184) |
| 32 | 1 | 0.8.0 | 52.9 | 96.7 (95–108) | 83.4 | 90.1 | 173.7 (126–270) |
| 32 | 1 | Current | 50.8 | 96.0 (93–106) | 77.8 | 85.2 | 163.0 (160–175) |
| 32 | 128 | 0.8.0 | 135.9 | 173.1 (171–179) | 81.8 | 87.9 | 169.6 (162–188) |
| 32 | 128 | Current | 128.9 | 170.8 (164–176) | 81.7 | 88.0 | 168.2 (160–182) |

Times are medians. The last column takes the median of each pair's
sum. Unchanged runs added zero bytes. The sum of file lengths in
`.dvn` grew by 1,504 bytes for the full commit and 1,598 across the
two staging commands. At 32 MiB and 128 files the current build read
69,589,167 bytes for the full commit and 2,882,095 across the two
commands. The [snapshot](../../dvn-core/src/repo/snapshot.rs) reads
working files and checks stored bytes when reusing content. These
runs do not isolate the individual costs of those checks.

The second comparison adds a third command, `dvn commit -m edit -- loans.csv`.
Repeat with `python scripts/small-edit-bench.py PREVIOUS CURRENT 3`.
The three-run medians below are from this second comparison alone.

| MiB | Other files | Build | Full, ms | Add and commit, ms | Named path, ms (range) | Named path, bytes read |
| ---: | ---: | --- | ---: | ---: | ---: | ---: |
| 4 | 1 | 0.8.0 | 104.2 | 173.3 | 96.0 (89–112) | 2,408,504 |
| 4 | 1 | Current | 108.7 | 172.0 | 90.3 (89–91) | 2,408,504 |
| 32 | 1 | 0.8.0 | 106.4 | 173.2 | 94.5 (93–102) | 2,424,200 |
| 32 | 1 | Current | 104.6 | 172.6 | 101.6 (94–130) | 2,424,200 |
| 32 | 128 | 0.8.0 | 190.4 | 170.5 | 99.1 (91–100) | 2,446,535 |
| 32 | 128 | Current | 167.4 | 166.0 | 83.0 (82–97) | 2,446,535 |

The named path added 1,504 bytes. Across 114 fresh repositories,
the unchanged commit made no revision, both data IDs agreed across
builds and modes for each input, all 228 tree exports matched the
source files and `fsck` passed. The full scan and the named path had
overlapping times with a single 32 MiB file. Splitting the same bytes
over 128 files made the full scan slower on both builds. When only
one known path should be committed, the existing path argument
already avoids most of these reads. Profile the per-file work before
changing the full scan. Size and timestamp were identical across the edit.

#### Reuse the file length when scheduling a scan

**2026-12-30.** With 512 tracked files on NTFS, initial inspection
took 49–56 ms before reading the contents. Checking paths concurrently
alone left the median near 300 ms. Keep the length from inspection for
grouping small files and stop if a growing file exceeds that allowance.
The scan still checks the path, reads every byte, verifies reused
content and rechecks the open file's identity against the final path.

Compare release builds against `f159778` with four threads and
256 MiB. Split 32 MiB of seeded random bytes evenly over 512 files
in one directory. Alternate the order of six pairs of unchanged
`commit -a` runs. Median elapsed time went from 312 to 258 ms.
For the 32 MiB, 128-file full scan in the small edit benchmark,
four alternating pairs took 141 and 132 ms at the median. The ranges
overlapped (127–153 and 113–172 ms). All 16 exports and both data
IDs agreed and all eight repositories passed `fsck`.

On WSL2 ext4 compare `f159778` and `2af7340` in release mode with
fault injection enabled. Generate the two CSV inputs on Windows
and use the same bytes on Linux. Run the full commit part of the
benchmark in 18 alternating pairs each for 128 and 512 other files
totalling 32 MiB. All 144 exports from the 72 fresh repositories
matched. Both data IDs agreed and `fsck` passed throughout.

The median difference within pairs for an edited file was +0.14 ms
at 128 paths and −1.67 ms at 512. The new build was faster in 9 and
10 of 18 pairs respectively. At 128 paths both builds shifted from
about 40 to 90 ms partway through the run. The separate medians
(43 and 65 ms) are sensitive to that shift. There is no clear
improvement for the edited file on this volume.

### Leave a temporary name alone after publication

**2026-12-30.** In four [competing writer tests](../../dvn-cli/tests/workflow/concurrent.rs),
another process created a file at the old temporary name after a
successful rename. [Export](../../dvn-core/src/checkout/export.rs) and
[repair](../../dvn-core/src/pack/repair.rs) deleted it on success. A failed
[pack index](../../dvn-core/src/pack/write.rs) or a failed sibling in a
[record batch](../../dvn-core/src/format.rs) also deleted it. Cleanup now
ends at each successful rename. The failed writes leave HEAD and
staging unchanged and can be retried.

Across both chunk profiles and both storage modes on Windows, all
20 competing writes survived and 64 exports after retry matched
byte for byte. The control claimed the destination before export.
Both dvn and `git checkout-index --prefix=copy/` refused to overwrite
it, kept the working edit and exported the same 1,358 bytes on retry.
On Linux the export test passed with both exclusive rename and the
hard-link fallback.

These checks cover immediate cleanup. [Garbage collection](../../dvn-core/src/maintenance.rs)
still treats generated names inside private repository directories
as disposable.

### Preserve existing files when installation fails

**2026-12-30.** The old Git writer removed a pre-existing
`.dvn-new-<pid>` after failing to create it. [Git file updates](../../dvn-cli/src/git/files.rs)
now claim a fresh name. Tests cover the collision, a failed rename,
retry, a new executable hook and an existing hook with mode 0700.
[Metadata](../../dvn-core/src/format.rs), [tags](../../dvn-core/src/tags.rs) and
[the lock](../../dvn-core/src/lock.rs) share one installation step. It
cleans up only after successful creation and leaves directory sync
to the caller. All 101 [mixed Git cases](../../dvn-cli/tests/mixed/mod.rs)
passed on Linux with `DVN_MIXED=1000-1100`.

In a Linux repository, `dvn git on` and its retry preserved the
colliding file, Git's HEAD and distinct staged and working versions
of a tracked file. With umask 027, the new `.gitattributes` had
mode 0640.

### Protect live objects when the filename changes case

**2026-12-30.** In three Windows repositories, changing an ID in
a filename to uppercase made `gc` remove the current state, pack
or pack index. Each passed `verify` before cleanup and failed after.
[Garbage collection](../../dvn-core/src/maintenance.rs) and [state
pruning](../../dvn-core/src/repo/refs.rs) now compare decoded IDs.
The [regression test](../../dvn-cli/tests/workflow/project.rs) also
checks the preceding state survives publication and is collected
later. Eight Windows cases across both chunk profiles and two
spellings kept unrelated files, removed three stale objects each
and restored all 24 versions exactly. Four cases also exercised the
documented rename from `.rdv` to `.dvn`.

### Share ordered path selection with working files

**2026-12-30.** [Restore](../../dvn-core/src/checkout/restore.rs),
[add and partial stash](../../dvn-core/src/index/add.rs) and [unmerged
paths](../../dvn-core/src/merge.rs) share the ordered path lookup.
For [2,048 names among 8,192 files](../../benchmarks/checkout.md#select-working-files-for-restore-and-add),
restore fell from 996 to 930 ms and add from 1,566 to 1,462 ms.
The timing ranges overlapped for one file and for a folder.
Both builds agreed on output, staged changes, state IDs and working
bytes across 120 commands including 67 refusals. Add used the same
physical files to keep the index hints identical. Eight checkpoints
agreed with Git 2.45.2, including a partial stash with a staged
deletion. The [regression test](../../dvn-cli/tests/index/restore.rs)
covers overlapping arguments, ignored files and missing paths.

### Select staged paths without scanning every name per argument

**2026-12-30.** [Pathspecs](../../dvn-core/src/paths.rs) look up exact
names and use ordered ranges for folders. [Index operations](../../dvn-core/src/index.rs)
share the lookup. Restoring [2,048 names among 8,192 files](../../benchmarks/checkout.md#restore-many-paths-in-the-index)
fell from 403 to 50 ms. One name took 46 ms. Across 90 restores,
resets and removals both builds agreed on state IDs, output and
working bytes, including 40 refusals. A [full scan](../../dvn-core/src/tests.rs)
agreed in 2,816 selections. Five staged restores agreed with Git
2.45.2. The [restore tests](../../dvn-cli/tests/index/restore.rs) include
overlapping arguments and a late refusal.

### Isolate writes and share readers

**2026-12-29.** [Retry tests](../../dvn-core/src/tests/intent.rs) reproduce a
lost parent, a stale reflog message and limits left by a callback. After
an injected sync error the next commit kept the published amendment.
Row history now checks one exact historical file. The [probe](../../dvn-core/src/table/probe.rs)
agreed on disk and in both storage profiles for eight HDF5 cases.
The [reader contracts](../../dvn-core/src/table/reader.rs) separate schema,
decoding, coverage and row access. The [tree walk](../../dvn-core/src/model/changes.rs)
matched direct counts on 6,561 tree pairs and cut the median for
100,000 files from 29.9 to 1.0 ms on Windows.

The first probe read 4.75 MiB for one sparse CSV edit. Reusing an
unchanged prefix and the delimiter sample passed the original
[4 MiB read limit](../../dvn-core/src/tests.rs) on Windows and Linux.

### Select paths before preparing the index

**2026-12-29.** [Selection for add and stash](../../dvn-core/src/index/add.rs)
applies the same ignore rules to files, folders and patterns. Two of
five staging comparisons with Git differed when forcing a folder.
All five now agree. The [folder test](../../dvn-cli/tests/index/mod.rs)
checks that repeating `dvn add -f -- data` includes ignored files
under `data` and leaves an ignored file outside it alone. Eight extra
[mixed runs](../../dvn-cli/tests/mixed/mod.rs) of 90 Git and dvn actions
each passed on Windows with `DVN_MIXED=1008-1015`.

### Separate preparation from publication

**2026-12-29.** [Commit](../../dvn-core/src/repo/commit.rs) and
[staging](../../dvn-core/src/index/add.rs) share [snapshot storage](../../dvn-core/src/repo/snapshot.rs).
Staging now prepares the next index without replacing the live one.
In the [callback test](../../dvn-core/src/tests.rs) the old code retained a
second tracked path in memory when the caller caught a panic during
`add`. The new code left the entire state unchanged and the same
handle committed only the original file. The
[path commit test](../../dvn-cli/tests/index/mod.rs) stops just
before and after publishing `HEAD` with another file staged and edited.

[Checkout preflight](../../dvn-core/src/checkout/preflight.rs) checks every
path before [installation](../../dvn-core/src/checkout.rs) opens a transaction.
A conflict on the last path leaves both working files and the staged
bytes intact. The [recovery tests](../../dvn-cli/tests/workflow/recovery.rs) stop a
two-file restore at nine points and run recovery twice.

On Windows, builds from before and after the refactor alternated writes
to the same repository, once with each build going first. All 70 output
comparisons agreed and 76 exports matched the expected bytes, including
an empty file and an edited binary file just over 4 MiB. Eight
extra [mixed Git and dvn runs](../../dvn-cli/tests/mixed/mod.rs) passed with
`DVN_MIXED=1000-1007`. See [where a write takes effect](../../docs/engineering.md#where-a-write-takes-effect).

## Merge and rebase

### Protect corrections omitted by a published Git merge

**2026-12-30.** The [four retention cases](review-2026-12-30.md#corrections-behind-a-git-tag)
now have a [regression test](../../dvn-core/src/lock_tests.rs). It constructs
the 0.8.0 merge using just the Git parents, then opens the repository
again. Before the fix, the new commit succeeded without a tag. The
[commit check](../../dvn-core/src/lock/history.rs) now uses the same
starting points as [garbage collection](../../dvn-core/src/reflog.rs)
on the proposed state, excluding reflogs.

Repeated the Windows example with the installed 0.8.0 publisher,
with and without a tag, and a current publisher without a tag.
Only the untagged 0.8.0 case stopped. Exit 3 left the Git index,
the lock, the working CSV, unstaged code and published graph unchanged.
After tagging and retrying, all three cases exported all three saves
by ID after explicit reflog expiry and collection. The submitted
graph retained the same IDs and parents. All three passed `fsck`.
The check cannot recover saves already missing from the author's clone.

Two more Windows runs started with the 0.8.0 publisher. A fresh
recipient fetched the four published commits, restored the lock and
committed a change without being asked to tag unavailable saves.
In the author's clone, merging a code-only branch on top of the old
merge retained the lock. The next data commit stopped until the author
tagged the last correction. All three exports matched after expiry
and collection. In both runs the submitted graph was unchanged and
`fsck` passed. On Linux all 101 additional mixed Git and dvn cases
passed with `DVN_MIXED=1000-1100` in a release build.

### Compare each change once when planning a rebase

**2026-12-30.** [Commit selection](../../dvn-core/src/sequence/rebase/order.rs)
reuses verified revisions and the bounded tree cache. It indexes
the smaller side and excludes every matching change. [Planning
both ways](../../benchmarks/rebase.md#compare-changes-on-two-branches)
fell from 1,468 to 460 ms and 1,151 to 367 ms. Peak memory rose
about 0.6 MiB. Straight history fell from 507 to 390 ms.
All 768 combinations of repeated changes and branch sizes agreed
with a direct comparison. Git 2.45.2 agreed on four plans.
Both builds rejected the same 23 of 40 damaged object cases
before the editor and agreed on the final retry.

### Publish merges and picks through one checkout path

**2026-12-30.** [Checkout](../../dvn-core/src/checkout.rs) now takes
the whole tree or a list of paths. An empty list touches no files.
Merge, pick, abort and stash share the same state transition with
or without working files to replace. A [merge of the same change](../../dvn-cli/tests/merge/history.rs)
kept both parents. Skipping or aborting an [empty pick](../../dvn-cli/tests/later/replay.rs)
left the unrelated edit intact. Git 2.45.2 and both dvn builds
agreed on files, status, branch and history in all three cases.
The two dvn builds recorded the same reflog actions.

### Advance the sequencer without copying the remaining plan

**2026-12-30.** [Replay](../../dvn-core/src/sequence.rs) walks the plan
by position, copies the remainder only when saving state and keeps
the same tree across skips. [Skipping 4,096 changes](../../benchmarks/rebase.md#skip-changes-during-a-rebase)
fell from 3,388 to 2,856 ms. Four skips still took 55 ms. The
[interactive test](../../dvn-cli/tests/later/interactive.rs) skips two
changes and pauses for an edit before a fixup. Files, status,
branch and history after continue or abort matched Git 2.45.2
with [`--empty=drop`](../../docs/git-compatibility.md#what-changed).

### Validate the number of steps in a saved sequence

**2026-12-29.** The decoder accepted a sequence with two steps
left and room to count only one. [State validation](../../dvn-core/src/model.rs)
now checks the total on read and write. The [pinned state test](../../dvn-core/src/tests/state.rs)
round-trips the largest valid count and rejects the next one.
The decoder also normalizes the instructions once without copying
the list of commit IDs.

### Check upgrades with published wheels

**2026-12-30.** Run the [upgrade exercise](../../scripts/check-upgrade.py)
after packaging, as described in the [engineering guide](../engineering.md#make-correctness-observable).
Use Git to create the conflict. Save the original rate, a correction
and its withdrawal while resolving it. Construct the expected edges
from the saved commit IDs. Compare them with the Git tag in the writer
and in separate clones before and after the upgrade.

The Windows x64 run downloaded both pinned wheels and used the local
0.9.0 package as the candidate. Linux x64 on WSL2 used local copies of
the published wheels with 0.9.0 as the candidate. Each run checked a
four-commit publication from 0.8.0 and seven commits from 0.9.0.
Only the older case stopped with `unprotected-corrections`. The lock,
Git index and independent edits survived. After protecting that history,
both cases kept all three local saves through expiry and collection.
Both recipients of the 0.9.0 history exported all three by ID.
All four fresh clones per platform passed `verify` and `fsck`.

Two Windows controls failed as intended. A damaged release wheel
failed its checksum before execution. Substituting 0.8.0 as the
candidate exposed exit 0 at the commit that needs to stop with exit 3.
The same-version run provides a baseline for testing the next build.
The macOS run still needs confirmation in CI.

**2026-12-30.** Repeated both upgrades with the new Windows package
and a Linux debug build. After the first refusal in the 0.8.0
case, expired all reflogs and ran `gc` before creating the tag.
All three corrections still exported by ID and `fsck` passed. The
next commit again stopped with `unprotected-corrections`. The index,
working files, lock and published graph matched after both refusals.
After tagging and committing, a second collection kept the same
three saves. The 0.9.0 publication needed no protective tag.

**Local package rehearsal, 2026-12-30.** Rebuilt from the source
at `1552cb5` with [the packaging script](../../scripts/package.py).
Both the Windows and Linux x64 wheels passed both upgrades. On
Windows the package also passed the 27 recovery cases and the
damaged marker checks again. The Linux run used WSL with a private
Python 3.14 environment and an offline pip wheel. The installed
Linux executable and the executable extracted from the Windows
wheel each matched the corresponding build byte for byte. Both
packages still reported the workspace version 0.9.0. These runs
exercise local installation and recovery on the build machines.
Linux release portability and macOS still need the release runners.

### Resolve an interactive rebase plan once

**2026-12-29.** [Rebase planning](../../dvn-core/src/sequence/rebase.rs)
now searches the offered commit names in sorted order. Rejecting
a repeated pick after [2,048 steps](../../benchmarks/rebase.md#resolve-an-interactive-rebase-plan)
fell from 829 to 501 ms. Eight steps still took 37 ms. A prefix
must be unique within the plan. Tests check a rejected plan naming
another branch. Git and dvn agreed on files, status, branch and
commit order after continuing or aborting at the first edit.

### Give the rebase editor a private working file

**2026-12-29.** A malformed editor command left commit subjects in
the temporary directory. [The editor](../../dvn-cli/src/todo.rs) now creates
a unique file and closes it before editing. [Interactive tests](../../dvn-cli/tests/later/interactive.rs)
cover cleanup and interruption. Five error paths left no temporary
file and kept the branch, working file, status and reflog unchanged.
Git 2.45.2 keeps a rejected plan for editing after checkout. dvn
validates the plan before switching branches.

### Follow a change through a merge

**2026-12-29.** [History simplification](../../dvn-core/src/history/simplify.rs)
chooses which parents to follow. The [log](../../dvn-core/src/history/log.rs)
keeps the recorded parents and counts changes against the first one.
In the [history tests](../../dvn-core/src/history/tests.rs) a merge takes one
row from each parent and changes a third. Only the third row credits
the merge, with or without a commit graph.

Passing the root path from `Repo::pathspec` to `Repo::log` returned
only one of 44 commits after indexing. The root has no entry in the
changed-path filter. Comparing its trees now finds all 44 in both
cases. On Windows, 12 path and range selections agreed with Git.
Across 648 CLI runs before and after indexing, exit codes and both
output streams matched the previous build.

## Fetch and push

### Check the branch before storing records for a force push

**2026-12-30.** On Windows a stale [HTTP force push](../../dvn-core/src/http/backend.rs)
wrote a 131,120-byte record before rejecting the update. Injecting
`first-record-sync` returned `no-space` instead of `remote-changed`.
The server now checks the branch immediately after taking the lock.
The same request returned `remote-changed` with the fault enabled,
left no incoming records and preserved the new tip. The [overlap test](../../dvn-cli/tests/remote/web/credentials.rs)
exercises the failure after a second push and `gc`. The fault is now
called `incoming-record`.

### Keep unknown files when a transfer finishes

**2026-12-30.** Pausing a fetch at `receive-chunks` or a remote
[repair](../../dvn-core/src/remote/repair.rs) at `repair-received` and
adding `notes` in the transfer directory lost that file on completion.
[Cleanup](../../dvn-core/src/maintenance.rs) now checks one entry at a time
and removes the directory only if empty. The test puts an unknown
file and a nested directory beside the received files. On Linux it
also puts a symbolic link under a record name. Repeating both stops
on Windows left only `notes` in each directory, including after `gc`.
The fetched file and repaired pack matched the originals byte for
byte and both repositories passed `fsck`.

### Recover incoming records after a fetch process exits

**2026-12-30.** On Windows, a [stream fetch](../../dvn-core/src/wire/receive.rs)
with an isolated temporary folder left four records there when stopped
at either `receive-chunks` or `receive-records`. Stops at `before-head`
and `after-head` left none. All four retries restored the expected
bytes and passed `fsck`. Retrying left the earlier folders in place.

[Fetch and push](../../dvn-cli/tests/remote/web/transfer.rs) stage incoming
records under the receiving repository's writer lock. [Garbage collection](../../dvn-core/src/maintenance.rs)
recognises the files left after an interruption. A dry run leaves
them in place. An unknown file pins the directory. After interrupting
and retrying the sweep, `pull` restored the expected history and CRLF bytes.

An [HTTP push](../../dvn-core/src/http/backend.rs) stopped at
`record-renamed` left 131,120 bytes outside the repository. The
server began buffering the request before taking the lock, spilling to
an anonymous file above 64 KiB. The [threshold changed later](#use-the-record-budget-for-the-http-request). The same stop left one file for
`gc`, which removed all 131,120 bytes. In the [overlap test](../../dvn-cli/tests/remote/web/credentials.rs)
a second push and `gc` completed while the first request waited.
The stale force push then failed with `remote-changed`.

Git also staged a push under the receiver's objects directory. A
rejecting pre-receive hook left no reference or quarantine directory.
Retry, fetch, `gc` and pull reproduced the index, tip and working bytes.
Older system temporary folders have no reliable owner and stay untouched.

### Give each transfer its own temporary storage

**2026-12-30.** On Windows, 16 workers saw 56 failures in 4,608
directory creations in the original trial. An isolated test with
`tempfile` had none. Starting the workers together for each of 288
rounds gave 214 failures with the old [receiver](../../dvn-core/src/wire/receive.rs)
and none with the new one. The [regression test](../../dvn-core/src/wire/tests.rs)
keeps 64 transfers open together. Each root had mode 0700 on Linux
with umask 000.

An interrupted [HTTP push](../../dvn-core/src/http.rs) left its request
directory behind. The client now uses one temporary file and rewinds
it on every attempt. [Whole packs](../../dvn-core/src/web.rs) also stay
open by handle. The [interruption tests](../../dvn-cli/tests/remote/web/transfer.rs)
check cleanup before retry and compare the restored bytes afterwards.

### Measure the cost of staging an HTTP push

**2026-12-30.** Moving incoming records under the writer lock made
them recoverable after a crash. It also moved the cost of syncing
those records under the lock. In the 512-file case the tip and files
were identical. Total push time barely changed, but the repository
stayed locked for longer.

| Files | Revision | Temporary bytes | Allocated bytes | Total writer lock, ms | Longest hold, ms | Push, ms |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 1 | `7da53f0` | 442 | 16,384 | 66 (65–72) | 36 | 160 |
| 1 | `8eb549d` | 442 | 16,384 | 110 (106–113) | 50 | 128 |
| 512 | `7da53f0` | 124,104 | 4,227,072 | 200 (196–206) | 168 | 689 |
| 512 | `8eb549d` | 222,110 | 4,325,376 | 664 (632–684) | 398 | 684 |

Build each revision separately with `cargo build --locked --release -p dvn-cli`.
These runs used Rust 1.100.1 on WSL Linux, ext4. For each size, commit
one set of files named `item-00000.csv` and up. Write `id,value` and
one row containing the zero-based file number and 13 times that number
plus 3, with CRLF after both lines. Use the same client and commit for
both servers. Run `dvn push origin main` over loopback HTTP to a fresh
bare repository each time, with one `dvn http-backend` per request.
Alternate server order for five runs after one space measurement per
server. Times are medians, with the range for total lock time. No cache
flush between runs.

Time each exclusive [repository lock](../../dvn-core/src/repo/open.rs)
from acquisition to file close, summing the intervals for one push.
In the separate space run, pause after [filing the records](../../dvn-core/src/http/backend.rs)
in each metadata request. Sum the staging files and any open anonymous
request file in a separate system temporary folder via `/proc/PID/fd`.
Take the maximum across requests. Allocated bytes use 512-byte blocks
from `stat`. This measures server metadata staging. It excludes packs,
published objects, directory overhead and the client's request file.
The largest request included 98,006 buffered bytes after the push header.

Each receiver passed `fsck`, its full tip ID matched the sender and a
fresh clone reproduced every byte. With the last byte of a force push
withheld, another push and `gc` completed. Resuming the first returned
`remote-changed` and left the second tip in place on both revisions.

#### Write a private copy once

The [transfer directory](../../dvn-core/src/maintenance.rs) is private
and never reused. Write each framed record directly with exclusive
creation. On error the transfer stops. A retry starts in a different
directory. The [receiver](../../dvn-core/src/remote/receive.rs) still
checks the IDs and syncs its own copies before publishing references.
The [interruption tests](../../dvn-cli/tests/remote/web/transfer.rs)
cover an empty incoming record and the rename of a durable copy.

In a first paired run, overlapping builds and tests coincided with
wide variation for 512 files. Total lock times ranged from 751 to
2,569 ms at `8eb549d` and from 283 to 1,088 ms with direct writes.
Repeating the same five-run comparison without competing builds or
tests gave these results. Temporary space was unchanged.

| Files | Staging | Total writer lock, ms | Longest hold, ms | Push, ms |
| ---: | --- | ---: | ---: | ---: |
| 1 | `8eb549d` | 113 (106–127) | 49 | 126 |
| 1 | `75878da` | 67 (65–70) | 37 | 83 |
| 512 | `8eb549d` | 639 (630–701) | 382 | 657 |
| 512 | `75878da` | 261 (254–278) | 218 | 280 |

#### Use the record budget for the HTTP request

Direct writes freed the memory previously used to queue incoming
records. The [request buffer](../../dvn-core/src/wire.rs) now uses
half that allowance, leaving the other half for growth. The
[server](../../dvn-core/src/http/backend.rs) releases the buffer
before copying records into the repository. At `DVN_MEMORY=32MiB`
the request spills above 1 MiB. The [boundary test](../../dvn-core/src/wire/tests.rs)
checks the bytes after rewind at the limit and one byte beyond it.

Repeat the space measurement above with four threads and a 32 MiB
limit on the client and server. Compare `75878da` with `fab2092`.
Both runs per version gave the same sizes. Temporary bytes include
the live request file when the buffer spills.

| Files | Previous temporary bytes | New temporary bytes | New allocated bytes |
| ---: | ---: | ---: | ---: |
| 1 | 442 | 442 | 16,384 |
| 512 | 222,110 | 124,104 | 4,227,072 |
| 5,600 | 2,425,214 | 2,425,214 | 47,235,072 |

At 512 files this saved 98,304 allocated bytes. At 5,600 files both
versions spilled 1,069,814 bytes alongside 1,355,400 bytes of records.
The cost of allocating a separate file for each record dominates here.
All cases reproduced the full tip and every file in a fresh clone.
At the measurement points, Linux reported peak resident sizes of
9,380–10,028 KiB for the new server processes. These samples end
before the subsequent verification and reference update.

On Windows, stop `dvn http-backend` at `http-push-buffered` and
`incoming-record` with a tree payload of 131,072 or 1,048,642 bytes.
All four exits left the system temporary directory empty. The
second stop left one empty record. After `gc`, retrying the same
request asked for the missing history. HEAD stayed unchanged and
`fsck` passed.

#### Count distinct incoming records on NTFS

**2026-12-30.** With the Windows test build, clone an empty bare
repository twice, commit the CSV files above in one clone and push.
Pause the second clone at `receive-chunks` during a simulated SSH
fetch. Count the files in `.dvn/tmp/incoming-*` and sum their lengths
and the allocation sizes reported by `FileStandardInfo`. This excludes
filesystem metadata and uses no HTTP request file.

| Paths | Distinct files | Records | Length, bytes | Reported allocation, bytes |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 4 | 494 | 512 |
| 512 | 512 | 1,026 | 124,156 | 131,272 |
| 512 | 1 | 4 | 26,044 | 29,072 |

Repeating the first file's bytes at each path leaves a single commit,
tree, file record and page. Resuming the fetch removed the temporary
directory. After `pull`, all three cases matched the original tip,
restored every byte and passed `fsck`.

#### Keep small incoming file records in memory

**2026-12-30.** On NTFS compare the Windows test build at `4286f30`
with the bounded receiver. Use four threads, 32 MiB and simulated SSH.
Write 512 CSVs named `0000.csv` through `0511.csv` with a header `x`
and one integer, either the file number or always zero. Push to three
fresh bare repositories per case. Count temporary files at
`receive-chunks` in a separate fetch.

| Distinct files | Previous push, median ms | New push, median ms | Previous temporary files | New temporary files |
| ---: | ---: | ---: | ---: | ---: |
| 512 | 2,245 | 1,891 | 1,026 | 2 |
| 1 | 71 | 67 | 4 | 2 |

These timings include the whole push in a debug build. The 512-file
fetch left 22,735 bytes instead of 121,039. After `gc` and `pull`
every byte matched and `fsck` passed in all four cases.

Allow 512 KiB of the record budget for file records and pages,
including a charge per entry. Compute IDs locally and check them
again when saving. Commit and tree records and overflow still use the
private directory. At 32 MiB the HTTP request now spills above
768 KiB to leave room for these pages and buffer growth. The boundary
and interruption tests cover overflow, rewind and recovery.

Repeat on WSL2 ext4 in release mode with fault injection enabled.
With 1,200 distinct CSVs the interrupted fetch left 2,402 records
(283,407 bytes) at `f159778` and 678 (117,903 bytes) at `2af7340`.
The second fetch used memory and disk together. After `gc` and `pull`,
all 1,200 files matched and `fsck` passed. With identical content
the count went from four to two. In eight pushes per build to fresh
repositories, alternating the order across pairs, medians went from
624 to 556 ms for distinct files and 26 to 25 ms for identical files.
Both builds had outliers near 1.8 seconds on the distinct files.

### Keep a forgotten file notice with its answer

**2026-12-30.** With a notice in a history or tree reply, a two-commit
clone passed `fsck` but could not restore the first version. A stale
file answer in an HTTP push had the same effect. The [receiver](../../dvn-core/src/wire/receive.rs)
now takes notices only for files requested in that answer. [HTTP push](../../dvn-core/src/http/backend.rs)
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
missing chunks and report damage. Both [handlers](../../dvn-core/src/wire.rs)
now reject that request before lookup. Both reached the empty store
at 65,535 and 65,536. The limit applies only to chunk requests.

Reading 65,536 IDs now borrows the 2 MiB message. Decoding and
summing one byte per ID fell from 354 to 11 microseconds over
seven paired Windows runs. Walking the bytes directly took 11 in both.
For 32 full batches [HTTP push](../../dvn-core/src/http.rs) produced the
same retry ID in 13 ms instead of 71, with peak working set down
from 135 to 68 MiB over five pairs. These measure the two functions
in isolation. All 16 local push, clone, pull and restore cases passed
with the two builds trading roles across stream and HTTP, both
chunk profiles and both storage modes.

### Retry a failed pack transfer on the same store

**2026-12-30.** After a bad final chunk, the open store still
reported a chunk from the deleted pack as present. [Pack transfer](../../dvn-core/src/pack/transfer.rs)
now tracks the packs added by each transfer and drops their entries
and open files on failure. Tests retry local and streamed transfers on
the same store in both pack formats. They read the previous and new
bytes and check that a failed repair leaves the original readable
even when the replacement has the same pack ID.

### Separate reference updates from object transfer

**2026-12-29.** [Push](../../dvn-core/src/remote/push.rs) decides which names
need sending from the advertised branches and tags. The
[receiver](../../dvn-core/src/remote/accept.rs) checks those names again under
its lock and checks ancestry once it has the commits.
[Fetch](../../dvn-core/src/remote/fetch.rs) selects tracking updates and prunes
only the requested remote. Both directions share [object discovery](../../dvn-core/src/remote/receive/plan.rs),
[chunk verification](../../dvn-core/src/remote/receive/chunks.rs) and the
[order of writes](../../dvn-core/src/remote/receive.rs). The main push, fetch
and receive functions went from 195, 146 and 184 lines to 64, 51 and
49 respectively, including documentation.

The [loopback HTTP tests](../../dvn-cli/tests/remote/web/transfer.rs) count
requests to the built server. An unchanged push with `-u` went from
three requests to one and still set the upstream. A forced push with
a tag named `Review` and a remote branch named `review` went from
seven requests to one. Both stopped after reading the advertisement.
A new tag still travelled when the branch was already up to date.

In the [Git merge tests](../../dvn-cli/tests/reproduce/transfers.rs) a local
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

### Recover a merge in a fresh clone

**2026-12-29.** The [Git reproduction test](../../dvn-cli/tests/reproduce/transfers.rs)
stops local push and fetch on either side of publishing the new HEAD.
After recovery and retry the clone has all seven commits and their
parent links. It restores the three intermediate saves, including the
reversal, and the exact files named by `dvn.lock`. Fetch leaves the
Git index, unstaged code and an independent data edit alone. A final
fetch transfers zero bytes. The [HTTP case](#separate-reference-updates-from-object-transfer)
also checks for another writer between publication and retry.

## Command dispatch and module structure

### Split the large modules by operation

**2026-12-29.** At the start of the review, 46 Rust files and one
Python script reached 700 lines. Of those, 28 exceeded 1,000 lines.
After formatting, the largest Rust file has 690 lines and the largest
Python file has 447. The split added 150 Rust files and 12 Python
files. Across both languages the total grew by 2,667 lines. See the
[map of responsibilities](../../docs/engineering.md#where-to-make-a-change).

| Work | Evidence from the Windows checkout |
|---|---|
| Share the [status scan](../../dvn-core/src/repo/status.rs) between standalone and Git-linked repositories. | Quick and exact checks agreed. In 11 repository states, 132 comparisons matched the previous build, including unmerged paths and files changed back after staging. |
| Separate pack lookup, encoding, writes and repair. Split transport and Git operations. | Both builds took turns writing the same repositories. All 70 output checks and 76 byte comparisons passed. All 648 log comparisons matched. |
| Separate row matching, comparison, display and format readers. Split the [independent checks](../../scripts/reader_checks) by format. | Both reader reports agreed on 3,168,141 cells in 263 files, none unread. All 6,675 artificial changes were detected. Four rounds of paired checks restored 208 versions and eight damaged files. |
| Group tests by operation under the same test binaries. | All 722 test names and outcomes matched after accounting for module paths and repeated names. The workspace passed 713 tests and ignored nine. The 100 public Rust documentation pages retained the same declarations. |

### Separate command dispatch from repository access

**2026-12-29.** The 1,515-line `execute` in the CLI made lock and Git
history decisions separately from the code that used them. The
[dispatcher](../../dvn-cli/src/command/mod.rs) now routes all 36 variants
to [handlers grouped by operation](../../docs/engineering.md#where-a-command-belongs).
In local comparisons, exit codes and both output streams matched in 329
argument and help cases and 150 repository cases. The
[shared-lock regression](../../dvn-cli/tests/workflow/recovery.rs) exercises 13
operations with another reader present.
