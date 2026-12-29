# Checkout, recovery and the index

## Reading history during an interrupted checkout

**2026-12-29.** On Windows the earlier build (`33a8461`) opened
the journal for the Git lock cache, then opened it again for recovery.
The [journal reader](../dvn-core/src/checkout/journal.rs) now gives
[repository open](../dvn-core/src/repo/open.rs) the changes that
recovery verified. A conflict leaves the cache alone.

Both release builds had interruption points enabled. Commit two
versions of `z.csv`, then interrupt checkout of the first version at
`backup-0`. Write an independent edit at the original path. For a
synthetic large [J record](../FORMAT.md), prepend 99,999 additions
named `a/000000.csv` through `a/099998.csv`, update the count and
frame, and renumber both staged files for `z.csv` to 99999.
No files for the earlier paths are needed. Recovery goes backwards
and stops at the conflict. The journal was 5,000,181 bytes.

Time `dvn log --oneline` including startup. After warming each
build once, alternate their order for seven runs each. Check both
commits, the warning, journal bytes, backup and independent edit
after each run. Both builds gave identical output. The control used
the same two commits with no interrupted checkout. The system cache
was left alone. Working set and process reads were sampled every 1 ms.

| Journal | Median ms before (range) | Median ms after (range) | Peak MiB before | Peak MiB after | MiB read before | MiB read after |
|---|---:|---:|---:|---:|---:|---:|
| 100,000 paths | 149.29 (148–153) | 80.08 (78–81) | 53.53 | 41.31 | 9.54 | 4.77 |
| None | 9.55 (9–10) | 9.54 (9–11) | 7.58 | 7.65 | <0.01 | <0.01 |

## Memory during checkout

**2026-12-29.** During cleanup, checkout used to hold its plan
while reading the journal back. It now releases the plan and uses
the paths from the verified journal for the report. The journal
still has to match the published state.

Compare `2f3fb80` and the change on Windows with interruption points
enabled in both release builds. Commit a directory named `data`.
For each integer `i` starting at zero, name one file with six digits,
a hyphen, 110 copies of `x` and `.csv`. Write `key,amount` and a row
with `i` and its remainder modulo 1,000, both lines ending in LF.
Move the directory aside before each run.

```sh
dvn --memory 32MiB --threads 1 --json checkout -f HEAD -- data
```

Check the names, contents, JSON and empty transaction directory
after every run. Finish with `dvn verify`. Alternate the order after
one warm-up per build. These are medians of five runs, including
startup. Read the Windows peak working set and I/O counters from
each process handle after exit. With 2,500 files both builds read
3.31 MiB and wrote 1.15 MiB. There was no clear change in speed.

| Files | Peak MiB before | Peak MiB after | Time before | Time after |
|---:|---:|---:|---:|---:|
| 2,500 | 15.00 | 14.08 | 5.13 s | 5.17 s |
| 5 | 8.84 | 8.80 | 32 ms | 32 ms |

## Restore paths already staged for deletion

On Windows, compare the release build of `6f02bd8` with checkout
validating the requested names against its existing base tree.
Commit `keep.csv`, then add 1,200 files under `data` in one commit.
Each contains the two lines `i,v` and `1,1`. Run `dvn rm -r data`,
stage new content for `keep.csv` and edit it again. Only the current
commit still names the 1,200 paths.

```sh
dvn --json --memory 32 restore --staged --worktree --source HEAD~1 -- data/f00405.csv
dvn --json --memory 32 restore --staged --worktree --source HEAD~1 -- data
```

Alternate the two builds for five measured runs per command after
one warm-up each. Compare output, status, working bytes, history
and reflog after each run. Check there is no pending transaction
and run `fsck` before and after the series.

| Paths | Previous median ms | Current median ms | Previous reads MiB | Current reads MiB |
|---:|---:|---:|---:|---:|
| 1 | 21.8 | 20.8 | 0.18 | 0.12 |
| 1,200 | 1,352 | 230 | 70.42 | 0.12 |

The folder took 1,338–1,381 ms before and 217–252 ms after.
Median peak working sets were 8.73 and 8.80 MiB. All checks agreed.

## Restore many paths in the index

In a Windows repository, commit `keep.csv` and 8,192 files under
`d`, from `0000` to `8191`. Each numbered file has the two lines
`k,v` and `1,1`. Stage a second version of `keep.csv` and leave a
third on disk. Compare release builds of `ba31f92` and the ordered
path lookup. Keep output and the saved state ID identical. None
of the selected paths needs a change.

```sh
dvn --json --memory 32 restore --staged -- d/0001
dvn --json --memory 32 restore --staged -- d
dvn --json --memory 32 restore --staged -- 'd/0*'
```

For the long list pass every fourth name, starting at `d/0000`,
as a separate argument after `--`. Alternate five measured runs
after one warm-up per build with the system cache left alone.

| Selection | Previous median ms | Current median ms |
|---|---:|---:|
| One name | 46.0 | 45.9 |
| Whole folder | 49.4 | 50.4 |
| Pattern | 46.9 | 46.5 |
| 2,048 names | 403.0 | 49.9 |

The long list took 401–404 ms before and 50–51 ms after. Median
peak working sets were 13.37 and 13.39 MiB. Both read 0.66 MiB.
Status, file bytes, log and reflog agreed, with no pending
transaction. Run `fsck` before and after the comparison.

## Select working files for restore and add

Use the same 8,192 files, unrelated edit, selections and timing
method as [the index comparison](#restore-many-paths-in-the-index).
Compare the previous Windows release build (`ab0b7e9`) with the
shared path lookup. Substitute each selection after `--`.

```sh
dvn --json --memory 32 restore -- d/0001
dvn --json --memory 32 add -- d/0001
```

| Selection | Restore before ms | Restore after ms | Add before ms | Add after ms |
|---|---:|---:|---:|---:|
| One name | 81.9 | 83.1 | 61.2 | 60.7 |
| Whole folder | 3,434 | 3,496 | 5,346 | 5,324 |
| Pattern | 485 | 489 | 711 | 709 |
| 2,048 names | 996 | 930 | 1,566 | 1,462 |

The long restore took 969–1,001 ms before and 925–939 ms after.
Add took 1,560–1,569 ms before and 1,458–1,504 ms after.
Median peak working sets for that list stayed below 16 MiB. Both
commands still check every selected file on disk. The single name
and folder ranges overlap across builds. Output, status, history,
reflog and file bytes agreed. Both series passed `fsck` and left no
transaction behind.

## Restore unchanged files

Use [the same Windows repository](#restore-many-paths-in-the-index)
and compare the release build of `5952c2c` with a checkout that
skips publication when the files and candidate state both match.
After one warm-up per build, alternate seven measured runs each.
Leave the system cache alone. Check the state ID before and after
each invocation. Compare stdout, stderr and the working bytes.

```sh
dvn --json --memory 32 restore -- d/0001
dvn --json --memory 32 restore -SW -- d/0001
```

For the second command, run it once first to clear any old status
hint. For a long list restore every fourth file. For a replacement
put `1,2` in place of `1,1` in the working copy of `d/0001` before
each plain restore.

| Selection | Before ms | After ms | Before writes MiB | After writes MiB |
|---|---:|---:|---:|---:|
| One working file | 73.4 | 64.4 | 0.34 | 0.00 |
| Index and working file | 61.9 | 54.3 | 0.34 | 0.00 |
| 2,048 working files | 914 | 908 | 0.34 | 0.00 |
| One replacement | 76.4 | 76.9 | 0.34 | 0.34 |

These are medians from process I/O counters and elapsed time.
The long list and replacement timing ranges overlapped. Reads
stayed the same. Median peak working sets were below 15 MiB.
Both versions published a new generation for every replacement.
Status, history, reflog and the unrelated edit agreed. No journal
remained. Run `fsck` before and after the series.

## Reuse the index as the restore source

Repeat the [unchanged file and replacement tests](#restore-unchanged-files)
with the Windows release build of `f983c97` and the build that
borrows the resolved index. Include an explicit `--source HEAD`
and an unknown path `no-such`. The latter must fail identically on
every run. These are medians of seven runs for each build.

| Restore | Before ms | After ms | Before reads MiB | After reads MiB |
|---|---:|---:|---:|---:|
| One working file | 65.0 | 57.9 | 1.65 | 1.32 |
| Index and working file | 55.3 | 55.5 | 1.32 | 1.32 |
| Explicit source | 62.9 | 62.6 | 1.65 | 1.65 |
| Unknown path | 65.2 | 58.0 | 1.98 | 1.65 |
| One replacement | 89.1 | 82.1 | 1.65 | 1.32 |

The default restore of an unchanged file took 63.7–66.3 ms
before and 57.2–58.7 ms after. Median peak working sets were
13.95 and 13.23 MiB. The ranges overlapped for replacements
and both explicit comparisons. Only replacements changed the
published state. Output, files, status, history and reflog agreed.

## Compare selected paths in the index

Use [the 8,192 files and unrelated staged edit](#restore-many-paths-in-the-index)
with the Windows release build of `3c030e9` and the shared ordered
lookup in diff. Run `dvn --json --memory 32 diff --cached -- d/0001`.
Substitute the same folder, quoted pattern and list of every fourth
name. Omit the name after `--` for the unrestricted comparison.
Alternate five measured runs per build after one warm-up each.

| Selection | Before ms | After ms |
|---|---:|---:|
| One name | 46.7 | 46.3 |
| Whole folder | 49.3 | 49.7 |
| Pattern | 47.5 | 47.0 |
| 2,048 names | 116.5 | 51.4 |
| Unrestricted | 49.2 | 50.3 |

These are medians. The long list took 116–121 ms before and
51–52 ms after. Both read 0.99 MiB and had a median peak working
set of 12.87 MiB. The other timing ranges overlapped. Check
output, status, the state ID, working files, log and reflog.
Run `fsck` before and after the comparison.
