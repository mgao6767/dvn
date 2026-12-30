# Engineering roadmap

**0.9.0 — reproduce a result across an upgrade.** A co-author
with a Git tag and the data history should be able to restore the exact
inputs, find the correction that changed a value and verify both versions.
An interruption must leave independent work safe.

The [30 December review](docs/investigations/review-2026-12-30.md) covers
the 46 commits from `v0.8.0` to `fab2092`. A reproduced risk to working
files or history takes priority over measurements.

## Upgrade checks

**2026-12-30.** The Windows and Linux checks now cover these cases.

- [Interrupted checkout](docs/investigations/repository.md#recover-additions-across-versions)
  preserves ambiguous additions from older journals. The Windows
  matrix and Linux external staging check passed.
- [Published Git merges](docs/investigations/repository.md#protect-corrections-omitted-by-a-published-git-merge)
  keep their IDs. A new commit stops if it would leave corrections
  protected only by reflogs. The nested merge and recipient checks
  passed. Keep the [recovery instructions](docs/git.md#corrections-saved-during-a-git-merge)
  for previously shared history.
- [Keyed history](docs/investigations/tables.md#check-keyed-changes-back-to-a-git-tag)
  matched independent readings of CSV and Parquet exports on Windows.
  A fresh clone attributed the correction to the selected author
  for both Git conflict resolutions. Next, check a third value
  introduced during resolution, including a reordered table.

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

Next extend the mixed-version wheel checks to macOS and Linux.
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
