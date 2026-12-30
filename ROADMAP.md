# Engineering roadmap

**0.10 — keep the evidence behind a published result.** A co-author
should be able to identify a correction by author and commit, recover
the exact files after upgrading and tell when an older push left part
of the history in the original clone.

The [0.10 review](docs/investigations/review-0.10.md) starts from
the published 0.9.0 packages. A reproduced risk to working files,
staged work or reachable history takes precedence over this order.
There is no target date for 1.0. It requires a separate decision.

## High priority

**2026-12-30.** Keep 0.10 under review until the current changes
pass [platform CI](.github/workflows/test.yml). The linked GitHub
runs below are for 0.9.0.

1. **Repeat interrupted checkout recovery on APFS.** The Windows
   package preserved the independent file that 0.9.0 removed when
   the preparation marker was damaged. The [27 upgrade cases](docs/investigations/repository.md#recover-additions-across-versions)
   preserved unrelated staged and working edits. Linux recovery
   waited for the original volume and restored the draft after
   three [mount substitutions](docs/investigations/repository.md#recover-additions-across-versions).
   It also waited for a renamed folder holding the only draft.
   All eight interrupted 0.9.0 upgrades on tmpfs and 28 mixed
   ext4 and tmpfs cases passed. Confirm the portable tests on macOS
   and check that the Linux runner actually ran the
   [mount test](docs/engineering.md#recovery-across-filesystems).
2. **Verify packaged upgrades on all three platforms.** The new
   Windows and Linux wheels passed the [upgrade check](scripts/check-upgrade.py)
   from both 0.8.0 and 0.9.0. The older saves survived reflog expiry
   and collection even before they had a tag. Both attempts to
   replace the lock stopped until the saves were protected.
   [Controls and procedure](docs/investigations/repository.md#check-upgrades-with-published-wheels)
   include the older unsafe behaviour.
3. **Confirm merge attribution in the [reader tests](.github/workflows/readers.yml).**
   With each local wheel, all 54 exports and 40 [keyed histories](docs/investigations/tables.md#check-keyed-changes-back-to-a-git-tag)
   matched per platform. The cases cover a correction, withdrawal,
   independent changes to the same value and deletion against a
   correction. Repeat the ten cases with the versioned release candidate.

## Measure the cost of saving a small change

**2026-12-30.** The [NTFS comparison](docs/investigations/repository.md#save-a-single-changed-row)
covered 114 fresh repositories. At 32 MiB in 128 untouched files,
committing the edited CSV by path took 83 ms versus 167 ms with
`commit -a`. The ranges overlapped with one untouched file. All
228 exports matched, including an edit preserving size and timestamp.

[Reusing lengths for scheduling](docs/investigations/repository.md#reuse-the-file-length-when-scheduling-a-scan)
cut the median unchanged full commit from 312 to 258 ms on NTFS
with 512 files. All 16 exports of the 128-file edit matched.
On ext4 all 144 exports matched. The edited file showed no clear
speed gain in 18 pairs per size. Next isolate the cost of syncing
metadata with the [same controls](scripts/small-edit-bench.py).

For transfers, [5,600 files on ext4](docs/investigations/repository.md#use-the-record-budget-for-the-http-request)
occupied 47,235,072 bytes for 2,425,214 bytes of temporary metadata.
[Bounded staging](docs/investigations/repository.md#keep-small-incoming-file-records-in-memory)
reduced temporary files from 1,026 to two for 512 distinct files
on NTFS and from 2,402 to 678 for 1,200 distinct files on ext4.
Next measure HTTP requests between 768 KiB and 1 MiB at 32 MiB.

## Platform and release checks

**0.10 review, 2026-12-30.** With the external staging changes,
the Windows workspace passed 844 tests with nine ignored. Linux
passed 848 with ten ignored. The staged manifest damage test added
during the Linux run passed separately on Linux and in the Windows
suite. Formatting and Clippy passed. The Linux CI mount step passed
locally and warned when private namespaces were unavailable. Both
local wheels passed the [package rehearsal](docs/investigations/repository.md#check-upgrades-with-published-wheels).
The new CI runs and macOS results are still outstanding.

**2026-12-30.** The [workspace checks](https://github.com/mgao6767/dvn/actions/runs/52634969981)
passed on Windows, Linux and macOS at `2af7340`, including
[recovery on APFS](docs/investigations/repository.md#read-or-write-while-a-restore-is-in-progress).
The [five-platform rehearsal](https://github.com/mgao6767/dvn/actions/runs/52634969819)
and [release](https://github.com/mgao6767/dvn/actions/runs/52645117243)
passed. The published Windows wheel protected untagged 0.8.0 corrections,
preserved staged Git changes and restored the corrections after
reflog expiry and garbage collection. Both Git merge resolutions
passed the CSV and Parquet check in fresh clones.

Before each release, repeat the upgrade cases with the packaged CLI
where fault injection is unnecessary. Check the [interface](docs/interface.md),
[change notes](CHANGELOG.md) and [release procedure](CONTRIBUTING.md#releases)
against the tested revision.

## Keeping this roadmap current

Follow the [engineering guide](docs/engineering.md). Leave a dated result
and the next question here. Move completed experiments, controls and
failed attempts to [repository operations](docs/investigations/repository.md)
or [table readers and comparisons](docs/investigations/tables.md).
Refactor where two code paths make the same decision differently.
