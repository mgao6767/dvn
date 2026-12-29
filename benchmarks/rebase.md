# Rebase planning and replay

## Resolve an interactive rebase plan

**2026-12-29.** Compare the Windows release built at `e9db956` with
the [rebase planner](../dvn-core/src/sequence/rebase.rs). The previous
lookup formatted every eligible commit ID for each edited line.
The planner now sorts references to the names already shown to the
editor. A binary search and at most two matches settle a prefix.
The order of the instructions still comes from the edited list.

Commit `value.csv` with two lines, `key,value` and `1,0`. In each of
2,048 further commits increment the value by one. Use a local editor
that checks the count of pick lines and appends another copy of the
first one. The last line must be rejected. This measures selection,
the editor and validation without rewriting any commits.

```sh
dvn --json rebase -i HEAD~8
dvn --json rebase -i HEAD~2048
```

Alternate the builds for seven runs after one warm-up each on the
same history. Times include startup. The system cache was left alone.
Both builds gave identical diagnostics and exit code 2. After each
run check the branch listing, status, reflog, HEAD, working file and
empty temporary directory.

| Commits offered | Previous median ms (range) | Current median ms (range) |
|---:|---:|---:|
| 8 | 37 (36–53) | 37 (36–39) |
| 2,048 | 829 (825–833) | 501 (494–521) |

Changing only the first pick to an edit paused with 2,047 steps
remaining. In both builds, abort restored the original working file,
branch and history, and `fsck` passed.

## Skip changes during a rebase

On Windows, compare release builds of `8f18bf6`, the same build
walking the plan by position and one that also keeps the current
tree across consecutive skips. Start with the same `value.csv` as
above. Alternate its value between 1 and 0 in 8,192 more commits.
Keep only the even-numbered picks in the editor. Their effect is
already present at the destination.

```sh
dvn --json rebase -i --onto HEAD HEAD~8
dvn --json rebase -i --onto HEAD HEAD~8192
```

Rotate the order of the three builds for six runs after one warm-up
each. Measure the entire command, including the editor. The system
cache was left alone.

| Skipped | Previous median ms | Walk by position ms | Also reuse tree ms |
|---:|---:|---:|---:|
| 4 | 54.5 | 53.6 | 54.6 |
| 4,096 | 3,388 | 3,279 | 2,856 |

For the long run the previous range was 3,372–3,397 ms and the
final range was 2,844–2,894 ms. Process reads fell from 7.05 to
6.14 MiB. Writes stayed at 0.85 MiB and peak working sets were
about 12 MiB. All three gave identical output, including every
skipped subject in order. The branch, tip, log and file bytes
were unchanged. Status and the temporary directory were empty
and `fsck` passed before and after the runs.

## Compare changes on two branches

Compare the Windows release build of `629cf91` with the planner that
reuses the revisions verified during the walk. Use the same `value.csv`
starting at zero. On `main` increment the value by one in each of
2,048 commits. From the base, make another branch `flip` with 1,024
commits alternating between 1 and 0. Both branches change 0 to 1.
That change appears 512 times on `flip`. Only the 512 changes back
to 0 should remain when rebasing it onto `main`.

Run `dvn --json rebase -i UPSTREAM BRANCH` with an editor that
checks the list against the expected subjects in order and repeats
the first pick at the end. As in the earlier editor test, this
rejects the list before checkout. Alternate five measured runs
after one warm-up per build. Leave the system cache alone.

| Upstream | Branch | Picks | Previous median ms | Current median ms |
|---|---|---:|---:|---:|
| First 4 of flip | First 8 of main | 7 | 41 | 39 |
| First 8 of main | First 4 of flip | 2 | 40 | 38 |
| Base | main | 2,048 | 507 | 390 |
| flip | First 1,000 of main | 999 | 887 | 279 |
| flip | main | 2,047 | 1,468 | 460 |
| main | flip | 512 | 1,151 | 367 |

For the last two rows, process reads fell from 3.50 to 1.41 MiB
and from 2.80 to 1.17 MiB. Median peak working sets rose from
10.16 and 10.19 MiB to 10.72 MiB. At `--memory 32`, three runs
gave medians of 462 and 369 ms and peaks of 10.85 and 10.70 MiB.
Both builds agreed on output, status, branch, history, reflog
and file bytes. The temporary directory stayed empty between runs
and `fsck` passed before and after each series.
