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
   On 30 December the [wheel check](scripts/check-upgrade.py) passed
   on Windows and Linux x64 with both the 0.8.0 and 0.9.0 publishers.
   Fresh clones agreed on the published graph before and after the
   upgrade. The [negative controls](docs/investigations/repository.md#check-upgrades-with-published-wheels)
   caught a damaged input and the older unsafe behaviour. Next confirm
   all three jobs in [CI](.github/workflows/test.yml), especially macOS.
2. **Attribute corrections saved while resolving a Git merge.**
   The [third-value check](docs/investigations/tables.md#check-keyed-changes-back-to-a-git-tag)
   passed on Windows and Linux x64 for CSV and Parquet on 30 December.
   The resolver received credit for both a correction and its
   withdrawal even when the final bytes matched the chosen parent.
   Moving an unchanged row added no history. When both parents
   reached the same value, its history followed the first parent
   even in a file taken from the second. A deletion against a
   correction followed the selected author. All 54 exports and 40
   keyed histories matched per platform. Repeat the ten cases with
   the packaged candidate before release.
3. **Keep recovery safe across upgrades.** All 16 Windows
   [interrupted checkout cases](docs/investigations/repository.md#recover-additions-across-versions)
   preserved the independent staged and working edits to a second
   file on 30 December. The original 0.8.0 control still loses the
   matching addition. The 0.10 reader now stops on a damaged
   preparation marker before it can withdraw an independent file.
   Both `status` and `recover` reproduced the loss with 0.9.0 on
   Windows and preserved the file with the new package.
   All 20 Windows and 22 Linux recovery tests passed. The Linux
   mount test now keeps the journal while the checkout volume is
   offline and restores the draft when it returns. A portable test
   exercises the same retry without mounts. Next repeat the extended
   recovery tests on APFS. A different external drive at
   the same path remains indistinguishable in existing journals.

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
