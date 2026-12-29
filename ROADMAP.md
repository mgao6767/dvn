# Engineering roadmap

These are proposed investigations in priority order. Start with one
question and check what has already landed. A reproduced risk to data or
history takes precedence over performance work. See the
[engineering guide](docs/engineering.md) for how to judge a change.

## 1. Check overlapping restores on macOS

**2026-12-30.** The [overlap test](dvn-cli/tests/workflow/recovery.rs)
passed again on Windows and Linux. [Previous runs](docs/investigations/repository.md#read-or-write-while-a-restore-is-in-progress)
cover NTFS, ext4 and tmpfs. Run `cargo test --locked --workspace --test workflow recovery::`
with `TMPDIR` on APFS. Confirm that both competing opens report
`repository-busy` and that independent edits survive recovery on
both sides of publication.

## 2. Check cleanup after a temporary name changes hands

**2026-12-30.** [Export](dvn-core/src/checkout/export.rs) checks the
temporary path again after installing the file. [Pack repair](dvn-core/src/pack/repair.rs)
also removes a temporary path on drop. Pause just after a successful
rename, recreate the old name with independent bytes and check both
files after cleanup. Include a failed installation as a control.

## Recent results

### Preserve existing files when installation fails

**2026-12-30.** The old Git writer removed a pre-existing
`.dvn-new-<pid>` after failing to create it. [Git file updates](dvn-cli/src/git/files.rs)
now claim a fresh name. Tests cover the collision, a failed rename,
retry, a new executable hook and an existing hook with mode 0700.
[Metadata](dvn-core/src/format.rs), [tags](dvn-core/src/tags.rs) and
[the lock](dvn-core/src/lock.rs) share one installation step. It
cleans up only after successful creation and leaves directory sync
to the caller. All 101 [mixed Git cases](dvn-cli/tests/mixed/mod.rs)
passed on Linux with `DVN_MIXED=1000-1100`.

In a Linux repository, `dvn git on` and its retry preserved the
colliding file, Git's HEAD and distinct staged and working versions
of a tracked file. With umask 027, the new `.gitattributes` had
mode 0640.

### Give each transfer its own temporary storage

**2026-12-30.** On Windows, 16 workers saw 56 failures in 4,608
directory creations in the original trial. An isolated test with
`tempfile` had none. Starting the workers together for each of 288
rounds gave 214 failures with the old [receiver](dvn-core/src/wire/receive.rs)
and none with the new one. The [regression test](dvn-core/src/wire/tests.rs)
keeps 64 transfers open together. Each root had mode 0700 on Linux
with umask 000.

An interrupted [HTTP push](dvn-core/src/http.rs) left its request
directory behind. The client now uses one temporary file and rewinds
it on every attempt. [Whole packs](dvn-core/src/web.rs) also stay
open by handle. The [interruption tests](dvn-cli/tests/remote/web/transfer.rs)
check cleanup before retry and compare the restored bytes afterwards.
An abrupt process exit can still leave a private directory of incoming
records in the system temporary folder.

## Earlier investigations

**2026-12-30.** All 60 entries from the previous roadmap matched
after adjusting relative paths. All 241 links in the roadmap and
the two collections resolved, including links to headings.

- [Checkout and recovery](docs/investigations/repository.md#checkout-and-recovery)
- [Staging and publication](docs/investigations/repository.md#staging-and-publication)
- [Merge and rebase](docs/investigations/repository.md#merge-and-rebase)
- [Fetch and push](docs/investigations/repository.md#fetch-and-push)
- [Command dispatch and module structure](docs/investigations/repository.md#command-dispatch-and-module-structure)
- [File readers](docs/investigations/tables.md#file-readers)
- [Diff and row comparison](docs/investigations/tables.md#diff-and-row-comparison)
- [Row history and key lookup](docs/investigations/tables.md#row-history-and-key-lookup)
- [Parquet columns and nested values](docs/investigations/tables.md#parquet-columns-and-nested-values)

## Continuing the work

When an item advances, add a short note under it with the date, what was
tested, a link to the evidence and the next unresolved question. Move
finished work out of the queue once its tests and results have a permanent
home. Group older results by operation above, keeping the controls,
failed attempts and limits. Keep release notes in [CHANGELOG.md](CHANGELOG.md).
