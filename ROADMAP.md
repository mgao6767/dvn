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

1. **Check upgrades on every packaged build in the platform tests.**
   Create the same Git project with the released 0.8.0 and 0.9.0
   wheels and open each with the candidate on Windows, Linux and macOS.
   Check the [0.8.0 omission](docs/investigations/repository.md#protect-corrections-omitted-by-a-published-git-merge),
   including refusal, protection by tag and retry. Compare the Git
   index and working files independently. After reflog expiry and
   collection, verify the original graph and export each correction.
   Check what a fresh clone can actually recover.
2. **Attribute a third value saved while resolving a Git merge.**
   Start from each side of the conflict. Reorder CSV and Parquet
   rows and save a new value. In a fresh clone, compare the tagged
   graph and filtered history with the author's commits and the
   [independently read exports](docs/investigations/tables.md#check-keyed-changes-back-to-a-git-tag).
   Keep the controls that simply choose either side.
3. **Keep recovery safe across upgrades.** Repeat the
   [interrupted checkout cases](docs/investigations/repository.md#recover-additions-across-versions)
   when changing a journal or publication step. Reopen twice and
   check independent edits, the index and every backup. Keep fault
   injection confined to test builds.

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
