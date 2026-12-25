# Measurements

Core i5-13600K with 20 threads, Windows build 26300, NTFS on an NVMe drive. Your numbers will differ, and each section says how to repeat it. [Measurements during development](development.md) compare earlier builds.

## Tables

A generated table of loan payments with 2 million rows and 7 columns, 79 MB as CSV and 80 MB as Stata. Each line is one commit on top of the first version. "Added" is what `.dvn` grew by, and `diff` compares the two commits.

| Version | CSV added, MB | Commit, s | `diff`, s | Stata added, MB | Commit, s | `diff`, s |
|---|---:|---:|---:|---:|---:|---:|
| First version | 15.1 | 0.11 | | 16.5 | 0.10 | |
| 100 rows inserted at random places | 0.03 | 0.12 | 0.05 | 0.03 | 0.13 | 0.09 |
| 30% of the rows removed | 2.56 | 0.27 | 0.20 | 3.86 | 0.26 | 0.20 |
| Columns in reverse order | 1.39 | 0.29 | 0.20 | 2.58 | 0.24 | 0.09 |
| A column of random numbers added | 6.68 | 0.37 | 0.22 | 8.09 | 0.38 | 0.07 |
| A column removed | 1.23 | 0.27 | 0.23 | 1.30 | 0.25 | 0.07 |
| One column recomputed in every row | 6.32 | 0.34 | 0.28 | 6.66 | 0.36 | 0.21 |
| A column added and 30% of the rows removed | 13.66 | 0.32 | 0.23 | 16.43 | 0.32 | 0.18 |

- `diff` counted exactly the rows that were added, removed or changed in every case.
- Every version was exported again and was identical to its source.
- Commits are from one run, `diff` is the best of three. The files had just been written, so the system still held them in memory.
- Removing random rows and adding a column at once costs the most, because hardly any stretch of the file stays whole.
- Measured again on 2026-12-25 with the build that says who commits: every size is the same, and no time moved by more than 0.05 s.

```sh
cargo build --release
python scripts/table-bench.py target/release/dvn    # needs numpy and pandas
```

### Parquet, ten times the rows, and the table ID

The same table as Parquet, which pandas wrote with Snappy: 17 MB for 2 million rows. And the same table with 20 million rows: 796 MB as CSV, 800 MB as Stata, 166 MB as Parquet. Measured on 2026-12-25 with the build after 0.4.0.

| Version | Parquet 2 M: added, MB | Commit, s | `diff`, s | Parquet 20 M: added, MB | Commit, s | `diff`, s |
|---|---:|---:|---:|---:|---:|---:|
| First version | 14.0 | 0.05 | | 140.1 | 0.14 | |
| 100 rows inserted at random places | 6.87 | 0.09 | 0.53 | 71.91 | 0.33 | 4.24 |
| 30% of the rows removed | 10.16 | 0.10 | 0.70 | 100.36 | 0.22 | 6.65 |
| Columns in reverse order | 1.11 | 0.07 | 0.02 | 24.98 | 0.23 | 0.07 |
| A column of random numbers added | 4.01 | 0.09 | 0.01 | 38.02 | 0.28 | 0.04 |
| A column removed | 0.00 | 0.08 | 0.01 | 2.63 | 0.16 | 0.03 |
| One column recomputed in every row | 0.02 | 0.05 | 1.05 | 0.17 | 0.12 | 9.45 |
| A column added and 30% of the rows removed | 12.73 | 0.08 | 0.70 | 125.76 | 0.23 | 6.68 |

| Version, 20 million rows | CSV added, MB | Commit, s | `diff`, s | Stata added, MB | Commit, s | `diff`, s |
|---|---:|---:|---:|---:|---:|---:|
| First version | 150.9 | 0.59 | | 163.2 | 0.55 | |
| 100 rows inserted at random places | 0.15 | 0.34 | 0.15 | 0.14 | 0.45 | 0.14 |
| 30% of the rows removed | 25.48 | 1.97 | 1.16 | 39.39 | 1.93 | 1.32 |
| Columns in reverse order | 15.30 | 2.19 | 1.25 | 22.42 | 1.78 | 0.56 |
| A column of random numbers added | 66.74 | 2.99 | 1.22 | 79.57 | 3.25 | 0.46 |
| A column removed | 12.59 | 2.09 | 1.25 | 12.79 | 2.01 | 0.45 |
| One column recomputed in every row | 63.73 | 2.78 | 1.53 | 65.01 | 2.70 | 1.48 |
| A column added and 30% of the rows removed | 137.09 | 2.42 | 1.72 | 162.77 | 2.55 | 1.31 |

| `dvn show --table-id` | CSV | Stata | Parquet |
|---|---:|---:|---:|
| 2 million rows | 1.65 s | 1.96 s | 3.35 s |
| 20 million rows | 16.5 s | 19.5 s | 32.9 s |

- Sizes and times grow with the rows: ten times the rows take about ten times as much, and no case falls out of line.
- Parquet is where dvn saves least and compares slowest. A Parquet file is compressed already, so rows that move change most of its bytes: 100 inserted rows add 6.9 MB where CSV adds 0.03 MB. `diff` has to unpack both versions, which takes seconds where rows changed. Where only columns came or went it reads the footer alone.
- The Stata and the Parquet file have the same table ID at both sizes, as they hold the same table. The CSV file has another: pandas writes `12345.0` there for a number that the other two hold as 12345.
- The table ID is by far the slowest of these, about a second for a million rows. That is why the lock keeps it only where asked.
- `diff` counted exactly the rows that were added, removed or changed, and every version was exported again and was identical to its source.

```sh
python scripts/table-bench.py target/release/dvn 20000000    # needs pyarrow as well
```

## Targets

Measured on a Core i5-13600K with Windows build 26300 and local NTFS on an NVMe drive, unless stated. Timings include process startup and syncs, except the historical summary, which times the library call. Cold rows evict only the fixture from the cache.

Except for the peak memory, these were measured with builds that packed with LZ4, on generated data.

| Target | Result | Met |
|---|---|---|
| CLI startup under 10 ms | 5–6 ms | Yes |
| Metadata status under 10 ms, up to ten paths | 8.1 ms median, 8.6 ms p90 for ten paths | Yes |
| Exact unchanged scan at 85% of a cold sequential read | 1 GiB with 16 workers: fixed 176%, Gear 177%. One worker reaches 59% | Yes, with several workers |
| Historical summary under 100 ms, 100 GiB, sparse edits | 96–100 ms on Windows, plus 5 ms of startup, and 29 ms on Linux, on synthetic manifests | Linux. Borderline on Windows |
| Unchanged commit stores nothing | 0 bytes, no commit | Yes |
| Object index under 0.05% of unique bytes | 0.018% for fixed blocks and 0.015% for Gear at 16 GiB | Yes |
| Sparse eight-byte edits under 100 MiB growth at 100 GiB | 68,552,744 bytes (65.4 MiB) for 409,600 edits with fixed blocks | Yes |
| Restore at 70% of a verified streaming copy | 1 GiB exports took 0.50–0.72 s. The copy took 1.01–1.26 s in an earlier run | Yes |
| Peak memory within 256–512 MiB | Below `--memory` for files up to 384 MiB, from 32 MiB up. See [One memory limit](development.md#one-memory-limit) | Yes |
| Multi-terabyte sizes | 1 TiB manifest traversal, a 100 GiB sparse file committed and verified, and 16 GiB of dense data restored | Partly |
| Same IDs for every worker count, codec and device | Identical, including CUDA | Yes |

### Checked again with 0.4.0

The rows above come from earlier builds. Three of them were measured again with the build of 0.4.0, on 1 GiB of generated data on a second, slower drive of the same computer, which reads about 130 MB a second when cold. The drive sets the pace there, so these say that the targets still hold where the disk is slow, and they do not replace the rows above.

| Target | Result with 0.4.0 | Met |
|---|---|---|
| Exact unchanged scan at 85% of a cold sequential read | Median of ten runs: 100% with one worker for both kinds of chunks. With 16 workers 93% for Gear and 88% for fixed blocks | Yes |
| Unchanged commit stores nothing | 0 bytes, no commit, in 83–88 ms when the file is in the cache | Yes |
| Restore at 70% of a verified streaming copy | Exports of 1 GiB took 7.5–8.5 s for the first version and 8.9–10.2 s for the edited one. The verified copy took 7.5–8.4 s, median 7.9 s of ten | Yes |

The rows at 16 GiB, 100 GiB and 1 TiB, the startup time and the historical summary were not measured again.

## Reproduce a run

```sh
cargo build --release --workspace --locked
cargo run --release --locked -p dvn-bench -- run --case sparse --profile cdc --storage compact --threads 1,4,8 --size 64MiB > results.jsonl
cargo run --release --locked -p dvn-bench -- report --input results.jsonl
cargo run --release --locked -p dvn-bench -- baseline --profile cdc --size 64MiB
cargo run --release --locked -p dvn-bench -- sweep --generations 7 --runs 1 --warmups 0
cargo run --release --locked -p dvn-bench -- run --case many-files --size 16MiB
cargo run --release --locked -p dvn-bench -- run --data uncut --size 256MiB --threads 1,16 --memory 32MiB --runs 1 --warmups 0
cargo run --release --locked -p dvn-bench -- scan --size 1GiB --profile cdc --threads 1,4,8,16
cargo run --release --locked -p dvn-bench -- clone --size 256MiB --generations 6
cargo build --release --locked --workspace --features dvn-cli/cuda,dvn-bench/cuda
target/release/dvn-bench gpu --runs 10
python scripts/sparse-growth.py target/release/dvn.exe SCRATCH_DIR 100
cargo test --release -p dvn-core -- --ignored --nocapture summarises
```

`--data records|csv|runs|zeros|uncut` replaces the random fixture contents. Each run records the peak resident memory of every subcommand. `--memory 64MiB` sets the limit for each of them and fails the run if one goes over it. CI does this on Linux, Windows and macOS. `DVN_DRIVE` also applies to the runs.

For a long-history fixture use `run --case history --size 256KiB --generations 1000 --profile cdc --runs 1 --warmups 0`. Both command and baseline result files support the report command.

The baseline command measures sequential reads, a synced streaming copy, in-memory BLAKE3, boundary scanning, standalone Zstandard and a filesystem clone probe. Select a fixture volume with the OS temporary-directory setting. Run and generate cap inputs at 1 GiB by default. Larger runs require an explicit `--max-size` and sufficient free space for data, history and exports. Use separate output files for distinct machines.
