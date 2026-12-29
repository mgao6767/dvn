# Comparing rows by key

## One scan of each version

**2026-12-29.** The old comparison hashed every key for each
partition. Two files of one million rows needed five scans of each
version at 32 MiB. The array of positions alone could outgrow the
memory allowance for matching.

The [scan](../dvn-core/src/table/diff/keyed/scan.rs) now hashes each
row once. [Sorted runs](../dvn-core/src/table/diff/keyed/runs.rs)
bring equal keys together and put paired positions in report order.
The merge reads at most 32 runs at once. When a sort exceeds its
allowance, it writes 37 bytes per input row for the first sort or
nine per output position for the second. Intermediate passes can
hold two generations of runs. The sorter writes no cell text.

Both Windows release binaries read the same generated CSVs with
columns `id,x`, LF endings and IDs from 0 to 999,999. The second
column was the ID modulo 17 except in the last row, where 1 changed
to 2. Each run checked the count and both reported rows.

```sh
dvn --threads 1 --memory 32MiB --json diff --key id --no-index a.csv b.csv
```

Medians of four timed runs after one warm-up, alternating the order
of the binaries and settings. Peak working set includes the executable
and runtime. Process reads include temporary files.

| Memory | Seconds before | Seconds after | Peak MiB before | Peak MiB after | Read MiB before | Read MiB after |
|---|---:|---:|---:|---:|---:|---:|
| 32 MiB | 1.83 | 0.77 | 36.5 | 35.7 | 175.8 | 143.4 |
| 512 MiB | 0.68 | 0.67 | 94.3 | 101.6 | 63.9 | 64.6 |

At 512 MiB all positions fit in memory. The complete pairs took
more space than the former list of old positions in this sparse case.
At 32 MiB a single run of ten million rows per side took 9.0 seconds,
peaked at 38.2 MiB and read 2,202 MiB. It found only the last change
and left no files in its temporary directory. This run has no timing
baseline.

The [merge tests](../dvn-core/src/table/diff/keyed/tests.rs) check
cancellation across multiple passes. The [duplicate test](../dvn-core/src/table/diff/keyed/duplicates.rs)
splits 10,000 occurrences of 17 keys across 323 runs in reverse order.
The first repeated position and total must be right on each side.

Twelve comparisons matched the earlier executable byte for byte.
The four cases used reversed and edited rows, late repeats, a single
key repeated throughout one version and disjoint sets of keys. Each
ran with one and four threads at 32 MiB and one thread at 512 MiB.

Two Windows processes were interrupted after crossing write thresholds
of 2 MB and 77 MB during the million-row comparison. Neither left a file
in its private temporary folder. Both inputs still had their original
checksums and a retry reported one change. The [CLI regression test](../dvn-cli/tests/paired/rounds.rs)
also makes the temporary folder unavailable and repeats the comparison
with enough memory to finish in RAM.

## Space while matching mostly disjoint keys

**2026-12-29.** Run the [Linux check](../scripts/check-pair-space.py)
with unprivileged user namespaces available. Each test volume exists
only in the child process's private mount namespace.

```sh
python3 scripts/check-pair-space.py target/debug/dvn
```

Each CSV has 250,000 rows keyed by a 40-character code and an integer.
Only 25,000 keys occur on both sides. With one worker at 32 MiB, the
first sort writes 500,000 fingerprints of 37 bytes each. A listing
orders 475,000 positions, each nine bytes. The two files overlap for
part of the merge.

On Linux under WSL, a 1 MiB tmpfs filled while writing fingerprints.
A 19 MiB tmpfs filled while writing positions for a three-row listing.
Both returned `no-space` and exit 5 with empty stdout. Free blocks and
inodes returned to their original counts before each mount disappeared.
The retry reported 225,000 additions, 225,000 removals and no changed
values. The first three additions began on line 25,002. Both input
checksums survived every run.

Before, `--limit 0` also ran out of space at 19 MiB. Counting unmatched
keys during the merge now leaves just 25,000 shared positions to order
in memory. The summary fits. Sampling open temporary files every 5 ms
on unrestricted runs gave a peak of 18,500,000 bytes for the summary,
down from 21,644,960. The listing still used 21,644,960 bytes.

Windows release builds gave byte-identical JSON on the same inputs.
These are medians of seven runs per build after warming each once,
alternating their order. Process I/O includes the temporary files.

| Changes shown | ms before | ms after | MiB read before | MiB read after | MiB written before | MiB written after |
|---|---:|---:|---:|---:|---:|---:|
| 0 | 297.45 | 271.49 | 100.24 | 96.16 | 21.72 | 17.64 |
| 3 | 297.04 | 297.22 | 101.24 | 101.24 | 21.72 | 21.72 |

## Short listings

**2026-12-29.** The same 250,000-row files need just 25,000 shared
positions and up to three removals to list the first three changes.
Before, all 475,000 positions were sorted. These Windows release
builds used the same settings as above, alternating order for seven
runs after warming each once. The baseline was `b850553`. All JSON
matched byte for byte. The ranges below include all timed runs.

| Selection | Median ms before (range) | Median ms after (range) | MiB written before | MiB written after |
|---|---:|---:|---:|---:|
| `--limit 0` | 271.75 (269–274) | 272.00 (271–274) | 17.64 | 17.64 |
| `--limit 3` | 298.97 (297–313) | 275.95 (273–281) | 21.72 | 17.64 |
| `--changes 2: --limit 3` | 309.29 (304–315) | 276.20 (273–289) | 21.72 | 17.64 |

On Linux both the summary and listing now fit in 19 MiB and peaked
at 18,500,000 temporary bytes on the unrestricted retries. To exercise
the second sort the [check](../scripts/check-pair-space.py) also asks
for three changes starting at 300,001 with 400,000 rows per side. The
first sort fits in 29 MiB. The second fails cleanly there. Its retry
returns three removals starting on line 75,002. All failed comparisons
released the space before unmount and left both inputs intact.

## Earlier in-memory comparison

**2026-12-29.** [Column selection](../dvn-core/src/table/diff/compare.rs)
now precedes both ways of matching rows. [Work division](../dvn-core/src/table/diff/partition.rs)
and [counting changes](../dvn-core/src/table/diff/tally.rs) are separate.
For a key, the [scan](../dvn-core/src/table/diff/keyed/scan.rs) groups
rows by key, the [duplicate check](../dvn-core/src/table/diff/keyed/duplicates.rs)
counts repetitions across batches and the [matcher](../dvn-core/src/table/diff/keyed.rs)
records the old position of each new row. The [second read](../dvn-core/src/table/diff/keyed/changes.rs)
can use those positions to fetch changed pairs in file order. The two
comparison entry points went from 194 and 183 lines to 43 and 30,
including documentation.

The [direct lookup test](../dvn-core/src/table/diff/keyed/tests.rs)
checks all 4,225 pairs of ordered subsets of four distinct keys.
The [CLI tests](../dvn-cli/tests/paired/rounds.rs) repeat
keys at the end of a 220,000-row CSV. One and four workers at 32 MiB
report the same first duplicate and count as one worker at 2 GiB,
whether the repeats are in the old or the new file.

On Windows the two builds agreed on wide Stata files with 160,000
rows at 32 MiB, with one and four workers. One case changed a price
in every row. Another inserted a row at either end and removed one
in the middle. Both positional and keyed comparisons reported the
expected changes. The ordinary release builds also agreed on 135 CLI
comparisons. Direct lookups in Python verified the values, positions
and order of 73,171 reported rows across 40 pairs of CSV files with
two-column keys.

Before switching to sorted runs, the positions kept for pairing took
eight bytes per changed pair. These are medians of seven runs per
build, alternating the order, on a 310,000-row CSV with `--key id`,
`--threads 1`, `--memory 32MiB` and nine JSON entries at most. The
Windows peak working set includes the executable and runtime as well
as the comparison buffers.

| Operation | Peak MiB before | Peak MiB after | ms before | ms after |
|---|---:|---:|---:|---:|
| Reverse and change every row | 35.60 | 33.17 | 344.58 | 341.31 |
| Reverse, insert two, remove two and edit three | 31.62 | 31.57 | 293.05 | 294.08 |
| Append three repeated keys | 30.55 | 30.48 | 292.71 | 292.46 |

The Windows workspace passed 724 tests with nine ignored. The two
new tests passed and every earlier test was accounted for. All 2,205
public declarations matched. The independent format checks covered
104 pairs with 442 changed rows, 208 exact restores and eight damaged
files. All 3,168,141 cells agreed with the reference readers. The
checks detected all 6,675 injected changes.

Keep Linux and macOS workspace checks on the release checklist.
