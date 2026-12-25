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
