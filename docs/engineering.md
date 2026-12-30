# Engineering dvn

Years after a paper appeared, a co-author has the Git tag and a copy of
the data history. Can they recover the exact inputs, find the commit
that changed one value and check the answer themselves?

That is the standard for dvn. It should take a few familiar commands,
ordinary files and one executable. A small project should need no setup
beyond the first commit. A large one should keep the same workflow.

The [contribution rules](../CONTRIBUTING.md) describe what belongs in
dvn and how to test it. The [roadmap](../ROADMAP.md) lists the next
questions to tackle. Use this guide to decide how to answer them.

## Start with a real operation

Write down the command, the state before it runs and what the user
should find afterwards. Include what happens if the command fails and
the user tries it again. Run a small example against the current build.
For a bug, keep the smallest failing case as a regression test.

Trace the operation from the command line through the engine to the
bytes on disk. Look for an existing mechanism that already makes the
decision you need. Remove duplicate decisions where you can. Keep the
change small enough for a reviewer to follow the whole operation.

For a Git operation, run the equivalent sequence with Git in a separate
temporary repository. Compare the index, working files, references and
history. A matching exit code alone tells you little. Check the
[compatibility notes](git-compatibility.md) before changing an intentional
difference. For example, a script can repeat a commit with nothing new
to save, and a new path still needs `add`.

## Where to make a change

Keep one owner for a decision. A parent module holds the types shared
by the operations below it. A child owns the work specific to one
operation. Prefer a private helper, then `pub(super)` for a helper
needed by its neighbours. Re-export the existing library interface
from the same place as before.

| Question | Start here |
|---|---|
| Which version does a name select? | [Revision lookup](../dvn-core/src/repo/resolve.rs) and [Git names and locks](../dvn-cli/src/git/history.rs) |
| Which working files need reading? | [Status](../dvn-core/src/repo/status.rs) and [untracked files](../dvn-core/src/index/rules.rs) |
| Which paths changed between two stored trees? | [Ordered tree comparison](../dvn-core/src/model/changes.rs). [Merge and replay](../dvn-core/src/merge.rs) also check conflicted paths that kept our copy. |
| What belongs in a stash? | [Add selection](../dvn-core/src/index/add.rs), [saving both versions](../dvn-core/src/stash/push.rs) and [applying them](../dvn-core/src/stash/apply.rs) |
| Can the scanner reuse a chunk boundary? | [Old cuts](../dvn-core/src/reuse/prior.rs), [new cuts](../dvn-core/src/reuse/search.rs) and [worker results](../dvn-core/src/reuse/workers.rs) |
| Where is a chunk and how can it be reused? | [Index lookup](../dvn-core/src/pack/index.rs), [encoding](../dvn-core/src/pack/encode.rs) and [pack writing](../dvn-core/src/pack/write.rs) |
| Which references can move? | [Fetch and clone](../dvn-core/src/remote/fetch.rs), [sending a push](../dvn-core/src/remote/push.rs) and [accepting it](../dvn-core/src/remote/accept.rs) |
| Which objects must move between repositories? | [Missing history and files](../dvn-core/src/remote/receive/plan.rs), [chunk checks](../dvn-core/src/remote/receive/chunks.rs) and [pack transfer](../dvn-core/src/pack/transfer.rs) |
| How do two tables differ? | [File pair](../dvn-core/src/diff/pair.rs), [delimited rows](../dvn-core/src/rows/walk.rs), [fixed rows](../dvn-core/src/table/diff/compare.rs) and [keys](../dvn-core/src/table/diff/keyed.rs) |
| How does a format turn bytes into values? | For Parquet, follow [page decoding](../dvn-core/src/table/parquet_rows/pages.rs) through [values](../dvn-core/src/table/parquet_rows/values.rs) to the [independent Arrow checks](../scripts/reader_checks/arrow.py). |

Review a file as it approaches 700 lines, including test code. Look
for decisions that change independently or calculations repeated in
another operation. Keep the steps of a transaction together so the
order of writes remains visible. Group tests by operation and keep
the shared setup in their parent. When moving tests, compare the old
and new test lists, including ignored cases and repeated names.

### Follow a diff from paths to rows

Start with a staged edit and a second edit on disk. Compare `diff`,
`diff --cached` and `diff HEAD`. [Selection](../dvn-core/src/diff/select.rs)
chooses the versions and names. A conflict can exist even when both
copies have the same bytes. If the file also changed, print both the
conflict and the changes, counting the path once.

The [working file reader](../dvn-core/src/diff/working.rs) gets the
manifest and IDs from one scan. A written report can prepare a batch of
small files together. A callback can stop at any file, so read the next
one only after the callback continues. The [repository comparison](../dvn-core/src/diff/repository.rs)
checks which versions are available before passing a pair to the same
[comparison](../dvn-core/src/diff/pair.rs) used for `diff --no-index`.
Only storage views need the set of new chunk IDs.

Use the same [format probe](../dvn-core/src/table/probe.rs) for a file
on disk and a committed one. Read signatures at logical file offsets.
The first storage chunk can end inside a header. For HDF5, check the
possible superblock offsets in the first MiB without copying the gaps.

Use [Text::append_range](../dvn-core/src/rows.rs) to read across
pieces into a bounded buffer. A short read leaves the available bytes
in place. [Parquet](../dvn-core/src/table/parquet/footer.rs) needs
the whole range. [Stata](../dvn-core/src/table/stata/long.rs) can
use a complete long string dictionary even if the labels that follow
it are missing. Both propagate I/O errors.

The [reader contracts](../dvn-core/src/table/reader.rs) separate the
schema, cell decoding, coverage and row access. Column matching needs
only the schema. Decode comparable bytes once and borrow them when
the stored cell already has the right representation. Check coverage
before claiming an exact result.

A [stream](../dvn-core/src/table/stream.rs) reads across pieces.
Even the two bytes of a gzip signature may be in different pieces.
Keep a short stream distinct from an error reading the next piece.
Readers convert their own epochs and units before calling the
[calendar](../dvn-core/src/table/calendar.rs). Test one tick
before midnight as well as midnight itself. A date outside the
calendar falls back to the reader's own numeric spelling.

The [table comparison](../dvn-core/src/table/diff/compare.rs) resolves
column names, renames and keys first. Without a key, the [row walk](../dvn-core/src/table/diff/walk.rs)
compares the stretches that may differ. [Workers](../dvn-core/src/table/diff/partition.rs)
can split a long stretch at matching rows. Join their results in file
order so the same limit always shows the same changes.

With a key, a row can move anywhere. The [scan](../dvn-core/src/table/diff/keyed/scan.rs)
hashes the key and shared values once per row. If these notes exceed
their memory allowance, merge [sorted runs](../dvn-core/src/table/diff/keyed/runs.rs)
from an anonymous temporary file. Sorting by key, side and row puts
the first occurrence before [every repeat](../dvn-core/src/table/diff/keyed/duplicates.rs),
even across runs. Check both versions before reporting a change.

The [matcher](../dvn-core/src/table/diff/keyed.rs) emits one position
per key. Sort [shared positions](../dvn-core/src/table/diff/keyed/positions.rs)
by new row to detect moves. Gaps give the additions. Removals come
last in old row order. A short listing needs only their [earliest
positions](../dvn-core/src/list.rs), including enough to skip the
requested offset. Count every match. Use the external sort for a
larger selection. Read [changed pairs](../dvn-core/src/table/diff/keyed/changes.rs)
in ascending order on each side. List changes and additions in new
row order, then removals in old row order. The [old row cache](../dvn-core/src/table/diff/keyed/ahead.rs)
allows a forward reader to show earlier values after a reorder.

For fixed rows, build the [summary](../dvn-core/src/table/diff/summary.rs)
from all columns, including those the user chose to hide. Compute the
[column order](../dvn-core/src/table/diff/display.rs) once per report.
The [listing](../dvn-core/src/table/diff/listing.rs) must number the
first batch before writing the heading. A reader may still have to
decline the comparison at that point.

### How status uses the index

Start with a committed file, stage a longer version, then put the
original bytes back on disk. The working file matches `HEAD`, yet
`status -s` must report `MM`. A size check against the index settles
only the second letter. [Status](../dvn-core/src/repo/status.rs) checks
both versions before deciding whether to read the file. A Git lock
supplies its own sizes so this also works when a clone lacks the
original data. The [index comparisons](../dvn-cli/tests/index/parity.rs)
exercise the staged and working states against Git.

## Where a command belongs

[main.rs](../dvn-cli/src/main.rs) handles process setup, global options,
output and errors. The [command match](../dvn-cli/src/command/mod.rs)
routes every variant to a handler. Its arguments and the decision to
open a repository belong together in that handler.

| To change | Start in |
|---|---|
| Initialisation, Git setup, configuration and maintenance | [project](../dvn-cli/src/command/project.rs) |
| Staging, commits, switching branches and restoring files | [worktree](../dvn-cli/src/command/worktree.rs) |
| Logs, branch names, tags and reflogs | [history](../dvn-cli/src/command/history.rs) |
| Status, showing data and comparisons | [inspect](../dvn-cli/src/command/inspect.rs) |
| Merge, revert, cherry-pick, rebase and stash | [sequence](../dvn-cli/src/command/sequence.rs) |
| Remotes, transfers and the server entry points | [transfer](../dvn-cli/src/command/transfer.rs) |

Follow the operation through to the engine. For example, `checkout`
can switch branches, restore staged data or export a file. Export needs
only a shared lock. The [workflow tests](../dvn-cli/tests/workflow/recovery.rs)
exercise that distinction with another reader present. The
[contract tests](../dvn-cli/tests/contract/mod.rs) check what a person or
script sees.

## Following a change through a merge

A merge can take one observation from each parent and correct a third.
The [history walk](../dvn-core/src/history.rs) supplies commits in order.
[History simplification](../dvn-core/src/history/simplify.rs) checks
parent one first. If the selected paths or values match a parent, follow
that parent and omit the merge. A correction made in the merge keeps the
merge and follows both sides. The [row lookup](../dvn-core/src/observation.rs)
compares values, so reordering a table alone does not change the answer.

For `log --key`, [resolve the names](../dvn-core/src/table/lookup.rs)
in each revision. The [key scan](../dvn-core/src/table/lookup/key.rs)
checks the exact spelling and rejects a second match. Always read the
selected values from that revision, even when the key stayed put.

For [delimited text](../dvn-core/src/table/csv/single.rs), a lookup
uses the same record boundaries as display and comparison. The
[splitter](../dvn-core/src/rows/delimited.rs) keeps the original
fields when they fit the header. If a quote is left open and the
width is wrong, try the record reader's rule. A quote in a measurement
such as `6"` cannot open a quoted field. Use the second split only
if all quotes close and the width matches. Validate and search the
same fields. Preserve the original split and the first two physical
lines for `t1` IDs.

The [IPAC reader](../dvn-core/src/table/ipac/header.rs) uses aligned
header bars to locate fixed-width fields. Bars in a caption are data.
Always try the original delimited reader first for a table ID. Its
interpretation can differ from the one used to display or compare
the file. During [sequential lookup](../dvn-core/src/table/lookup.rs)
hold a match until the last record has passed validation. A later
record can contain a duplicate or an invalid field.

For columnar data, [intersect matches](../dvn-core/src/table/lookup/columns.rs)
by row number. Keep looking after the first match so a second one
in another batch still makes the key ambiguous. [Feather](../dvn-core/src/table/feather/key.rs)
projects the key fields in file order. If no earlier row matched,
restore the requested columns before decoding the last batch. The
reader can then show the result without reading that batch again.

In [Parquet](../dvn-core/src/table/parquet_rows/key.rs), a column used
only for display occupies no bytes in a comparison row. Search the
key columns directly. Pages can end at different rows in each column.
The [schema](../dvn-core/src/table/parquet_rows/shape.rs) determines
whether a missing field belongs to a present record. Use the same
[nested value](../dvn-core/src/table/parquet_rows/nested.rs) for a
key, a displayed row and a comparison.

For a [whole Parquet row group](../dvn-core/src/table/parquet_rows/groups.rs),
the manifest can establish which key columns are unchanged. Include
the key spellings, column paths and types, row count, codecs and exact
piece ranges covering the dictionaries and pages. A moved group keeps
its relative row and a [second copy](../dvn-core/src/table/parquet_rows/tests/groups.rs)
counts again.

For a miss, remember the longest prefix needed by any window in the
group. A change beyond it cannot introduce a match. When the manifest
alone cannot settle the lookup, the reader needs the piece holding
the first page header. Check the exact encoded bytes of the first
column or the entire key when they fit in that piece. Include the
codec and length of each column. Use the same cache budget and never
open another piece just to check the cache.

The [reader](../dvn-core/src/table/diff/version.rs) decides whether
the bytes of a row suffice to interpret it. If they do, the
[block cache](../dvn-core/src/table/lookup/blocks.rs) can reuse the
position of a match or a checked absence. Each layout has its own
answers. Count a match every time its block occurs. A row across a
boundary depends on both chunks. If a third chunk contributes, scan
that row and resume at the next one. The [tests](../dvn-core/src/table/diff/tests/keys.rs)
compare these decisions with a full scan and count the bytes read.

When a lookup runs out of [cache space](../dvn-core/src/table/lookup/blocks/cache.rs),
finish that revision with the entries it has. Before the next table,
keep entries used in either of the previous two tables. This lets two
alternating layouts survive a sweep. Looking up a boundary row always
visits the starting block and its layout first. Their numbers stay
unique for the entire query, including after entries expire.

A changed-path Bloom filter can rule out a change relative to the first
parent only for literal file and directory names. Compare the trees for a
pattern or the root. Run the [history tests](../dvn-core/src/history/tests.rs)
with `cargo test --locked -p dvn-core history::` to check the same merges
before and after building the index.

[Log entries](../dvn-core/src/history/log.rs) retain the recorded parents
and file counts against parent one. Only the [graph](../dvn-core/src/graph.rs)
draws lines past hidden commits. An older Git lock that names only file
contents belongs to the newest matching commit, even if a filter hides it.

## Where a write takes effect

Start with the state the user expects to keep if the operation stops.
For example, stage two files, edit both again and commit just one by
name. The commit must take that file from disk. The other file still
has three versions, one each in the commit, the index and the working
folder. The [path commit test](../dvn-cli/tests/index/mod.rs) interrupts
the operation on both sides of the change to `HEAD`.

Keep the commit request and the reflog message with the operation.
A library caller can reuse a repository after a cancellation. A merge
always supplies its own parents. If publishing `HEAD` reports a sync
error after the rename, the open handle must agree with the published
state. See the [retry tests](../dvn-core/src/tests/intent.rs).

- [Selection and commit](../dvn-core/src/repo/commit.rs) decide which
  files to read and what to keep from the previous tree. A Git lock can
  name versions the local repository does not hold.
- [Snapshot storage](../dvn-core/src/repo/snapshot.rs) writes the packs
  and manifests and rechecks the working files. It takes a shared
  reference to the repository. The caller still owns the decision to
  publish. A stash checks reused data for both versions together.
- [Pack transfer](../dvn-core/src/pack/transfer.rs) adds incoming
  packs to the open store so later chunks can depend on earlier ones.
  A failed check must also remove those entries from the store.
  Otherwise a retry can skip chunks that are no longer on disk.
- [Path selection](../dvn-core/src/index/add.rs) checks tracked paths
  for removals and shares one set of ignore rules across file, folder
  and pattern arguments. It prepares a candidate index for `add` or
  `stash`. A [staged commit](../dvn-core/src/index.rs) reads the index
  even if the working files have changed again. A commit that updates
  `dvn.lock` publishes its state first so a retry can finish the lock
  without a second commit.

For checkout, [preflight](../dvn-core/src/checkout/preflight.rs) checks
the entire selection, including local edits and space on each volume.
An unchanged restore can stop here only if the proposed state also
matches. A file can already have the requested bytes while the index
or an unresolved conflict still needs updating. A stash can apply
its own index after restoring the working files.
[Installation](../dvn-core/src/checkout.rs) records the old and new
states in the [journal](../dvn-core/src/checkout/journal.rs), stages
the replacements and rechecks each path
immediately before moving it. [Recovery](../dvn-core/src/checkout/recover.rs)
uses the published `HEAD` to decide whether to undo the moves or
finish cleanup. A missing staged file means installation only after
preparation finishes. An addition needs an A journal and its
`prepared` marker. For older J and W journals, leave any addition in
place. To withdraw a file, reverse its rename and
keep it in staging until the journal is retired. A retry must leave
a new working file alone even when its bytes match the target.
On open, recovery passes the changes from the verified journal to the
Git lock check only when the new state was published. Cleanup recognises
staged targets by the same names. It leaves backups and unknown files alone.

### Recovery across filesystems

[File moves](../dvn-core/src/format/rename.rs) have two different
requirements. Checkout and recovery must transfer a name atomically
without replacing another file. The journal relies on which name
exists. When a Unix filesystem lacks exclusive rename, refuse the
move. Checking for an empty destination before an ordinary rename
would allow a concurrent writer's file to be lost.

A complete private file can be published by creating a hard link
and then removing the private name, as in [Git's object publication](https://github.com/git/git/blob/v2.45.2/object-file.c#L1792).
A crash between the two leaves the public file complete. A filesystem
that supports neither method cannot safely publish a new name.
The [recovery tests](../dvn-cli/tests/workflow/recovery.rs) simulate
unavailable exclusive rename with `DVN_TEST_IO=exclusive-rename`
and interrupt publication at `linked-file` in a test build.

For external staging on Linux, use an isolated mount namespace.
The [Linux x64 CI step](../.github/workflows/test.yml) runs the
[mount test](../dvn-cli/tests/workflow.rs) separately. If the runner
cannot create a private namespace, the step emits a warning. Check
the log for one passed test before counting that run as evidence.

For a checkout that mixes central and external staging, put a
temporary repository on ext4 and mount a small tmpfs at its `m`
directory. Commit `a`, `m/b` and `m/c`. Change the first two, remove
the third and commit again. Interrupt `checkout HEAD~1 -- .` in
the test build. Check for an A journal before reopening the repository.
Repeat for just the two replacements to exercise W.

Test `plan`, both of the first two staged files, `prepared`, both
backups, all three installations, `before-head` and `after-head`.
Also interrupt rollback at `withdraw-1` and `withdraw-2`. Recreate
an addition with the target bytes before installation or after
withdrawal. For a blocked replacement, check that the backup and
the independent edit survive before moving the edit aside. Recover
twice, compare all files and HEAD, run `verify` and check that no
staging directories remain on either volume.

At `backup-0` and `after-head`, hide the original volume under
a folder on the repository device, a separate tmpfs and a bind
mount from the original tmpfs. Each time check for exit 3 and
an intact journal. Put the original mount back and retry. Also
rename a subdirectory that holds the only backup of an unsaved
edit. The same mount can still be visible in that case. Recovery
must keep the journal until the original directory returns.

### When a push loses its reply

The [sender](../dvn-core/src/remote/push.rs) can tell from the advertised
names that nothing needs sending. It still has to check the Git lock and
record the tracking branch and any upstream requested with `-u`. A tag
can change even when the branch already points at the right commit.

The [receiver](../dvn-core/src/remote/accept.rs) checks names under its
own lock. It [receives the objects](../dvn-core/src/remote/receive.rs),
checks ancestry and only then [publishes the references](../dvn-core/src/tags.rs).
Fetch uses the same object checks. It rechecks the Git lock before
publication and updates the local history index afterwards.

Test both sides of publication. In the [Git merge test](../dvn-cli/tests/reproduce/transfers.rs)
the server drops the reply once it can read the new tip. A second clone
advances the branch. The first client must read the advertisement again
and refuse to overwrite that work. Check the parents of every commit
and export the intermediate corrections, even those later undone.

## Protect the things a user cannot reconstruct

**Files and identity.** A file ID names exact bytes. Two tables may
compare equal even when their files differ. Keep format-specific
interpretation in the readers. Verify restored files against the
originals, including bytes that the reader does not interpret. Preserve
older IDs and the pinned examples in the [repository format](../FORMAT.md).

**History.** A correction and its reversal can leave the original bytes
in place. Both commits still matter. Test what a second clone receives,
which parents remain reachable and which commit gets credit for a value
inherited by a merge. Distinguish the history stored from the history a
filtered command shows.

**Interrupted writes.** Identify the step that publishes a change. For
each write or rename that matters, interrupt the operation on either
side of that step and reopen the repository in a fresh process. Account
for the old and new versions, the index and any independent edits. Run
recovery twice. A retry must not discard the only copy of a file. Test
competing readers and writers when changing a lock or a transaction.

**Derived data.** A cache or index may save work only when it gives the
same answer as the full operation. Test it absent, stale, damaged and
rebuilt. Keep errors about missing or damaged source data visible. Check
what an index retains after `dvn forget`, including temporary files.

## Make correctness observable

Use a simple independent calculation for small cases. For instance, a
row-history test can record each edit while generating a table and its
branches. Compare that record with the actual commits, parents and
values returned by dvn. Comparing two builds alone can preserve a bug
they share.

Exercise the boundaries that could change the answer. Vary row order,
memory limits and thread counts. Put a duplicate key at the end of a
file. Distinguish an absent row, a missing value and an empty string.
Keep a seed and a short command for any failure found by a random run.
For a reader, compare with an independent implementation using the
[cross-checks](../scripts/crosscheck.py).
For a change to key lookup or row history, run
`python scripts/check-key-history.py target/release/dvn`. It needs
Git and PyArrow and works in a temporary Git project.

After packaging, run `python scripts/check-upgrade.py WHEEL` with
the path of the wheel just built. The [upgrade check](../scripts/check-upgrade.py)
downloads the 0.8.0 and 0.9.0 wheels for that platform and verifies
their [pinned checksums](../scripts/upgrade-wheels.sha256) before
running either executable. Use `--releases DIR` to supply those files
locally. Keep each CLI first on `PATH` while its Git hooks are in use.
The package smoke test checks pip installation separately.

Treat the [command interface](interface.md), [Git integration](git.md)
and [wire protocol](protocol.md) as contracts. Check the parts a script
sees, including ordering, counts, diagnostics and exit status. An error
should say what survived and give a safe next step.

## Measure the work

Predict how the cost grows with file size, edits, history depth and
branch count. Vary one at a time. Find out what dvn reads, decodes,
copies, allocates and writes before changing the algorithm. Start with
the simplest alternative that could remove the dominant cost.

Follow the [benchmark procedure](../benchmarks/README.md). Use release
builds on the same machine and input. Give separate source trees
separate Cargo target directories. Check that the test list includes
the new cases before comparing results. Record the revisions, workload,
commands, run count and variation. Distinguish first use from repeated
queries. State what was cached. Only call a run cold if the cache state
was controlled.

Count costs moved elsewhere. A faster lookup might make every commit
slower, grow the repository or require a long rebuild after a clone.
Measure those costs and include a case where the optimization cannot
help. Keep an optimization when the gain is repeatable, the answers are
right and the maintenance cost is justified.

## Leave a result another developer can check

Run the relevant tests, then review the diff against the original
example. Remove unnecessary machinery. Record the reproduction, evidence,
remaining limits and next experiment in the work item. If the evidence
rules out an approach, keep that finding so the next session can start
somewhere better.
