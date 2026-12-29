# Engineering roadmap

**Next milestone — reproduce a result across an upgrade.** A co-author
with a Git tag and the data history should be able to restore the exact
inputs, find the correction that changed a value and verify both versions.
An interruption must leave independent work safe.

The [30 December review](docs/investigations/review-2026-12-30.md) covers
the 46 commits from `v0.8.0` to `fab2092`. Start with item 1. Run the
APFS check whenever a Mac is available. A reproduced risk to working
files or history takes priority over measurements.

## 1. Protect files when an older checkout was interrupted

**Reproduced on Windows.** After a 0.8.0 checkout stopped at `plan`,
even `status --short` in the new build removed an independently created
file matching the intended addition. HEAD and the saved bytes survived.
The [16 recovery cases](docs/investigations/review-2026-12-30.md#interrupted-checkout)
show why missing staging files alone cannot establish ownership.

- Add the old writer's state to the [recovery tests](dvn-cli/tests/workflow/recovery.rs).
  Pair it with a real installation stopped before publication. Cover
  repeated recovery and the implicit recovery on open.
- Where the [journal](FORMAT.md#state-and-transaction-files) cannot
  distinguish them, preserve the file and provide a way to finish
  recovery. Check old J and W records, staged work and external staging.
  Retain automatic rollback where there is proof of installation.
- Repeat the version matrix. Account for older readers that cannot
  understand new evidence. Update the [precaution](docs/guide.md#publication-and-recovery)
  to describe any remaining limits.

## 2. Recover the history behind a Git tag

All [eight ordinary clone cases](docs/investigations/review-2026-12-30.md#ordinary-repositories)
passed. In the [Git merge test](docs/investigations/review-2026-12-30.md#corrections-behind-a-git-tag),
the 0.8.0 publisher sent four of seven commits. Upgrading the recipient
could only reveal corrections the publisher had sent. The author's
[local recovery steps](docs/git.md#corrections-saved-during-a-git-merge)
preserved all three corrections through garbage collection.

After a later data commit, explicit reflog expiry and collection, the
author could export **none of the three** without the local dvn tag.
Keep the four retention cases as a regression test using a 0.8.0
fixture. Check whether an upgraded author can detect at-risk saves
before replacing the lock. Use an ordinary merge and one already
protected by a tag as controls. Preserve the published merge ID,
staged and unstaged edits and exact locked inputs.

## 3. Verify one observation from source to restored file

Combine the [paired reader checks](scripts/check-diff.py) with the
[CSV history cases](dvn-cli/tests/reproduce/mod.rs). Extend the Git
example with a key such as `loan=001004`, a reordered
table, a missing value and a correction that is later withdrawn.
Use CSV and Parquet first. Compare `log --key`, `diff --key` and their
[JSON output](docs/interface.md#json) with values read independently
from every export. Include a duplicate key and check the diagnostic.
Keep file IDs independent of interpretation. Add formats only for a
specific gap. [Plain fixed-width text](docs/investigations/tables.md#identify-columns-in-fixed-width-text)
still needs a schema, and [nested Parquet](docs/investigations/tables.md#parquet-columns-and-nested-values)
already has coverage.

## 4. Measure the cost of saving a small change

Start with the [table benchmark](benchmarks/README.md#tables). Hold a
one-row edit fixed and vary the untouched bytes and file count separately.
Compare `v0.8.0` with the current release build on the same drive.
Record bytes read, storage growth and elapsed time for staging and commit.
Include an unchanged run and an edit preserving size and timestamp.
Compare IDs and exports with a full scan before considering any shortcut.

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
