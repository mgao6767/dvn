# Engineering roadmap

**Next milestone — reproduce a result across an upgrade.** A co-author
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
  Next, check a correction made on two branches and resolved in Git.
  Verify that the history attributes the selected value to its author.

## Measure the cost of saving a small change

**2026-12-30.** The [NTFS comparison](docs/investigations/repository.md#save-a-single-changed-row)
covered 114 fresh repositories. At 32 MiB in 128 untouched files,
committing the edited CSV by path took 83 ms versus 167 ms with
`commit -a`. The ranges overlapped with one untouched file. All
228 exports matched, including an edit preserving size and timestamp.

[Reusing lengths for scheduling](docs/investigations/repository.md#reuse-the-file-length-when-scheduling-a-scan)
cut the median unchanged full commit from 312 to 258 ms on NTFS
with 512 files. All 16 exports of the 128-file edit matched.
Repeat on ext4 with the [same controls](scripts/small-edit-bench.py)
before drawing conclusions about other filesystems.

For transfers, [5,600 files on ext4](docs/investigations/repository.md#use-the-record-budget-for-the-http-request)
occupied 47,235,072 bytes for 2,425,214 bytes of temporary metadata.
[NTFS measurements](docs/investigations/repository.md#count-distinct-incoming-records-on-ntfs)
show why distinct contents matter. Hold paths fixed, vary distinct files
and time creation and removal on both filesystems. Change staging only
if that cost materially affects total push time. Preserve ID checks,
bounded memory, crash cleanup and the repository format.

## Platform and release checks

- On APFS, confirm the volume backing `TMPDIR` and run
  `cargo test --locked -p dvn-cli --test workflow recovery::`.
  Both competing opens must report `repository-busy` and independent
  edits must survive on either side of publication. Record the revision
  and filesystem alongside [the other runs](docs/investigations/repository.md#read-or-write-while-a-restore-is-in-progress).
- Before a release, repeat the upgrade cases with the packaged CLI where
  fault injection is unnecessary. Check the [interface](docs/interface.md),
  [change notes](CHANGELOG.md) and [release procedure](CONTRIBUTING.md#releases)
  against the tested revision. Report any untested platforms explicitly.

## Keeping this roadmap current

Follow the [engineering guide](docs/engineering.md). Leave a dated result
and the next question here. Move completed experiments, controls and
failed attempts to [repository operations](docs/investigations/repository.md)
or [table readers and comparisons](docs/investigations/tables.md).
Refactor where two code paths make the same decision differently.
