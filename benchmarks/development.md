# Measurements during development

How builds before the first release compared with each other, for whoever works on dvn. All data is generated. Most of these builds packed with LZ4 and not with Zstandard, so times and stored sizes differ from those of the current one, which are in the [measurements](README.md).

Core i5-13600K, Windows build 26300, NTFS on an NVMe drive, unless stated.

## Using the whole CPU

Timing the phases of a 1 GiB commit showed one thread doing most of the work while the others waited: finding Gear cuts, writing, checksumming and syncing the pack. These steps now overlap or run on all workers. Stored data and IDs are unchanged. Medians in milliseconds, five runs before and six after:

| Command, 1 GiB | Fixed, before | Fixed, now | Gear, before | Gear, now |
|---|---:|---:|---:|---:|
| Initial commit | 1,376 | 667 | 1,956 | 982 |
| Commit with one edit per block | 641 | 363 | 870 | 431 |
| Unchanged commit | 129 | 92 | 149 | 126 |
| `diff --bytes` of the working file | 1,297 | 269 | 1,382 | 414 |
| `verify` | 1,781 | 412 | 1,961 | 581 |
| Export | 1,099 | 536 | 1,336 | 715 |
| `gc` | 1,757 | 418 | 1,979 | 585 |
| Peak memory of a commit, MiB | 12 | 40 | 23 | 71 |

The "before" rows used eight workers, then the default, which was one worker per logical CPU, up to sixteen. It now goes up to 64. In these runs first commits stopped improving at about eight workers because one thread wrote the pack.

### One memory limit

`--memory` used to apply to commits only and allowed for chunks of the usual length. It now holds for every command, and every queue, cache and pool gets its size from it. Peak memory in MiB, all measured with the SSD setting on this machine:

| 384 MiB file | Limit | First commit | Edited commit | `verify` | `diff --bytes` | Export | Checkout | `gc` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Longest chunks, Gear | 32 | 18 | 19 | 22 | 12 | 11 | 19 | 22 |
| | 64 | 35 | 38 | 27 | 22 | 16 | 33 | 28 |
| | 256 | 101 | 101 | 28 | 49 | 49 | 58 | 75 |
| Table, Gear | 32 | 25 | 28 | 27 | 23 | 21 | 27 | 26 |
| | 64 | 49 | 58 | 45 | 33 | 29 | 47 | 46 |
| | 256 | 92 | 106 | 46 | 54 | 44 | 67 | 64 |
| Table, fixed | 32 | 28 | 23 | 26 | 19 | 14 | 14 | 25 |
| | 64 | 49 | 38 | 39 | 23 | 20 | 22 | 38 |
| | 256 | 113 | 41 | 39 | 24 | 21 | 22 | 71 |

The first file is incompressible and has no Gear cut, so every chunk is 1 MiB long. `dvn-bench run --data uncut --memory 32MiB` makes such a file and fails if a command exceeds the limit, on any system. With one and with 64 threads, limits of 32, 64 and 512 MiB held as well. Repositories of 2,000 files of 33 to 60 KB and of 400 files of 300 to 500 KB peaked at 30, 54 and 84 MiB under the same limits.

What less memory costs, for a 512 MiB table (medians in milliseconds, three rounds, four for `diff`):

| Command | Before, 128 MiB | Now, 128 | Now, 64 | Now, 32 |
|---|---:|---:|---:|---:|
| First commit, Gear | 523 | 323 | 357 | 806 |
| First commit, fixed | 437 | 225 | 248 | 295 |
| Edited commit, Gear | 303 | 229 | 267 | 537 |
| Edited commit, fixed | 279 | 138 | 160 | 229 |
| `verify`, Gear | 70 | 69 | 78 | 106 |
| `diff --bytes`, Gear | 103 (256 MiB) | 111 | 143 | 224 |
| `gc`, Gear | 90 | 429 | 103 | 132 |
| `gc`, fixed | 85 | 399 | 78 | 91 |

`gc` is slower at 128 MiB because the first commit now has the memory to fill two packs, and `gc` joins them. It did the same before at the default of 256 MiB. For `gc`, `verify` and `diff`, "before" had no limit.

With default settings, files of 1 GiB of random data and 512 MiB of CSV took the same time as before within the noise, although the default for these 20 threads fell from 256 to 192 MiB. With as many threads as processors and the process restricted to two or four of them, tables of 512 MiB also took the same time. With eight, and with random data, single results varied by up to 30% in both directions. A default of 64 MiB for four threads made commits of an edited table take 1.33 times as long, so the default starts at 128 MiB. With 64 threads on these 20 processors no command was clearly slower.

The hard disk setting on this SSD made first commits take 1.10 (Gear) and 1.46 (fixed) times as long for 1 GiB of random data and 1.14 times for the table. `gc` then took 0.2 to 0.4 of the time, because there was only one pack. This is what an SSD costs that the system does not recognise.

Many small files are now hashed and restored together. Medians in milliseconds for 400 files of up to 40 KB, all of them changed, four rounds:

| Command | Before | Now |
|---|---:|---:|
| `status --exact` | 333 | 147 |
| `diff` of the working files | 255 | 119 |
| Checkout | 1,968 | 1,529 |
| Checkout without changes | 270 | 120 |

Commits and `verify` did not change. The rest of a checkout is moving files one by one, each move synced so that recovery knows how far it got. On the hard disk, large files took the same time as before within noise of about 10%, and a checkout of 100 small files 1.0 s instead of 1.7 s (two rounds).

**Compare builds from the same folder.** The same program needed 0.1 to 0.3 s longer for some commands when it ran from the temporary folder instead of the project folder, probably because of Windows Defender. Fewer processors were simulated by restricting the process. No other machine was measured, and the Linux and macOS code was only compiled. [Data](parallel/windows-limits.jsonl)

### Reusing memory

Chunks used to get a new zeroed buffer for every read, decode and compression. Buffers now go back to a pool shared by all threads. Medians in milliseconds of the previous build, which already filled two packs at once, and the current one. Random data is one 1 GiB file (four rounds), the table is 512 MiB of CSV (five rounds):

| Command | Random, fixed | Random, Gear | Table, fixed | Table, Gear |
|---|---:|---:|---:|---:|
| Initial commit | 487 → 494 | 571 → 494 | 323 → 240 | 424 → 301 |
| Commit with one edit per 256 KiB | 346 → 262 | 422 → 286 | 382 → 163 | 392 → 173 |
| `verify` | 302 → 160 | 338 → 165 | 180 → 70 | 171 → 76 |
| `diff --bytes` | 334 → 273 | 390 → 271 | 259 → 184 | 268 → 159 |
| `gc` | 1,004 → 515 | 1,228 → 496 | 806 → 426 | 851 → 440 |
| Export | 471 → 463 | 458 → 443 | 231 → 230 | 235 → 226 |
| Unchanged commit | 214 → 203 | 209 → 210 | 123 → 124 | 116 → 112 |

What changed:

- Buffer pool. On the table, an earlier step of this work that differed only in the pool needed 47 to 49% of the time for `verify`, 52 to 56% for `gc`, 59 to 66% for edited commits and 62 to 75% for `diff --bytes` (three rounds).
- `gc` reads records with all workers and leaves packs of 256 MiB or more alone while everything in them is in use. With a limit of 64 MiB, `gc` was faster still, but in a build that filled three packs at once, twenty commits of 144 MiB kept 40 packs instead of 7 and `verify` then took 1.26 times as long.
- All workers checksum one pack together. The parts of a BLAKE3 tree combine into the ordinary hash, so the format is unchanged.
- A patch of only a few bytes is stored without compressing the chunk for comparison. A test checks that it is the patch which the full comparison would make.
- On an SSD, chunks pass to the pack writer in the buffer they were read into, and file lists reach the disk while the packs are being finished. On a hard disk both made commits slower, so there each pack is still written in 4 MiB pieces, after the lists.

Initial commits of random data with fixed blocks, exports and unchanged commits did not change beyond the noise. On a hard disk, first commits of 384 MiB took about the same time as before (six rounds, medians 3.06 and 3.06 s) and `verify` fell from 0.23 to 0.09 s.

Not kept: link-time optimisation with one codegen unit changed nothing consistently and made a full build take 42 s. Longer work queues made Gear commits 6% faster and fixed ones slower. Three packs at once were 4 to 7% faster than two on 1 GiB of random data and no faster on the table.

The cost is memory. Committing 512 MiB of random data peaks at 72 MiB (fixed) and 132 MiB (Gear), against 63 and 92 before, and with `--memory 128MiB` at 36 and 78, against 31 and 41. `verify` peaks at 26 to 34 MiB instead of 9 to 13. [Data](parallel/windows-buffer-pool.jsonl)

### Many small files

Windows Defender checks every new file when it is first opened, which here takes several milliseconds. dvn keeps a few small records per file, so with many files this decides the speed. Medians in milliseconds for 600 files of up to 60 KB. Each command ran directly after a first commit in its own repository, three rounds:

| Command | Before | Now |
|---|---:|---:|
| First commit | 1,954 | 1,690 |
| Unchanged commit | 954 | 172 |
| `verify` | 6,578 | 644 |
| `gc` | 6,315 | 622 |
| Forced checkout of 300 changed files | 5,426 | 3,989 |
| `diff` of the working files | 422 | 414 |

- `verify`, `gc` and checkout open the records of up to 512 files in parallel instead of one after another.
- An unchanged small file is recognised by its ID alone. Its old records are not opened.
- The check happens once per file, so whichever command opens the records first pays for it. An unchanged commit used to do this for the next command. For 2,500 files, `verify` after unchanged and edited commits now takes 2.7 s instead of 1.1 s, while the first unchanged commit takes 0.7 s instead of 4.7 s.
- With 2,500 files the first commit took 0.85 of the previous time, an unchanged one 0.15 to 0.33 and one with 50 changed files 0.42 (three rounds).
- Flushing the file system log once for a batch of renames, instead of writing each one through, was about 9% faster. It was not kept, because its effect on a power cut could not be tested.

On the hard disk, a first commit of 100 small files took 2.5 s against 2.6 s before (seven rounds). [Data](parallel/windows-small-files.jsonl)

### Two packs at once

These runs predate the buffer pool. The drive had about 7 GB free at the time, so compare them only with each other.

On an SSD a commit now fills two packs side by side once it has stored 32 MiB, and finishes and checks them together. First version of a random 1 GiB file on NVMe, old and new build in random order, medians of twelve rounds in milliseconds:

| Command | Fixed, one pack | Fixed, two packs | Gear, one pack | Gear, two packs |
|---|---:|---:|---:|---:|
| Initial commit | 806 | 610 | 725 | 659 |

Compared round by round, the commit took 0.79 (fixed) and 0.85 (Gear) of the old time and was faster in 9 and 8 of 12 rounds. The drive was nearly full and single commits varied a lot.

- Commits of 64 and 128 MiB took 2 to 12 ms longer in medians of 15 to 22 runs. Waiting for 128 or 256 MiB before opening the second pack gave up part of the gain at 512 MiB and 1 GiB.
- Three packs were not clearly better than two, and their buffers would not fit the default 256 MiB next to sixteen workers. Peak memory rose from 40 to 63 MiB (fixed) and from 70 to 94 MiB (Gear).
- Writing plain files on the hard disk took about 9.5 s for two at once and 7.2 s for one, so hard disks keep one pack.
- Reading is not faster or slower. The same build exported a Gear file from both layouts in 543 and 553 ms (24 rounds) and verified them within 5% (7 rounds). A commit with one edit per block took the same time with both builds. The `verify_ms` values in the data were taken right after each commit and also reflect what that commit left in the cache.
- The two packs fill in turns, so a commit can leave a small third one. A later `gc` may join packs that fit in one.

[Data](parallel/windows-two-packs-1GiB.jsonl). The Linux code for this compiles but has not been run or timed.

What uses SIMD: BLAKE3 hashes with its own AVX2, AVX-512, SSE and NEON code, and patches come from AVX2, AVX-512, SSE2 or NEON byte comparison, chosen at run time. The search for Gear cuts interleaves four positions in ordinary code. An AVX2 version built on gather was 15% faster and one built on byte shuffles was no faster, so neither was kept. Zstandard picks its BMI2 code at run time. Its assembly decoder for x86-64 is built on Linux and macOS, and the Windows build of the `zstd-sys` crate leaves it out.

[Before, fixed](scan/windows-commit-1GiB-fixed.jsonl) and [Gear](scan/windows-commit-1GiB-cdc.jsonl) · [Now, fixed](parallel/windows-commit-1GiB-fixed.jsonl) and [Gear](parallel/windows-commit-1GiB-cdc.jsonl) · [One, four and eight workers, fixed](parallel/windows-workers-1GiB-fixed.jsonl) and [Gear](parallel/windows-workers-1GiB-cdc.jsonl)

## Scanning unchanged data

Workers read, hash and check spans in parallel. Fixed blocks have known positions. For Gear, the previous manifest suggests the cuts and every byte is still read and hashed. Where that fails, workers search neighbouring stretches for possible cuts and one thread picks the real ones. This works because a cut depends only on the last 19 bytes. Differential tests compare the result with a fresh byte-by-byte scan after edits near cuts, insertions, deletions, truncation and growth.

Unchanged commit of 1 GiB on NVMe as a share of a sequential read by one thread, median of six runs:

| Workers | Fixed, cold | Fixed, cached | Gear, cold | Gear, cached |
|---:|---:|---:|---:|---:|
| 1 | 59% | 36% | 59% | 36% |
| 8 | 146% | 140% | 126% | 122% |
| 16 | 176% | 157% | 177% | 157% |

On a SATA hard disk, cold unchanged commits reached 100% of the sequential read with one worker for both profiles. Fixed blocks reached 94% with eight and 91% with sixteen, and Gear 96% and 93%, in three runs each. More workers only add seeks there, so `--threads 1` is the better choice.

[NVMe, fixed](parallel/windows-scan-1GiB-fixed.jsonl) and [Gear](parallel/windows-scan-1GiB-cdc.jsonl) · [Hard disk](parallel/windows-hdd-1GiB.jsonl) · Earlier build: [NVMe, fixed](scan/windows-nvme-1GiB-fixed.jsonl) and [Gear](scan/windows-nvme-1GiB-cdc.jsonl), [16 GiB scans, fixed](large/windows-scan-16GiB-fixed.jsonl) and [Gear](large/windows-scan-16GiB-cdc.jsonl), [16 GiB commits, fixed](large/windows-commit-16GiB-fixed.jsonl) and [Gear](large/windows-commit-16GiB-cdc.jsonl)

## Sparse edits at 100 GiB

A sparse file with 4 KiB of random data in each 256 KiB block, on the hard disk, with one random eight-byte edit per block and fixed blocks. The repository grew from 2,159,578,665 bytes by 68,552,744. `verify` passed for both versions, and undoing the edits gave the original ID again. The first commit took 9 minutes and the second 20, mostly seeks. The empty parts make this a test of growth, not of speed on 100 GiB of real data. It used the build before the parallel changes, whose packs matched the new ones to within 0.01% in a smaller comparison. NTFS sets aside the full size of a sparse file once it is read, so free space falls by about 110 GB although the test stores 49 GB. [Result](large/windows-sparse-100GiB-fixed.jsonl)

## CUDA experiment

These rows predate the parallel pack writer. An RTX 3080 with driver 610.88 hashed batches of 256 KiB chunks and matched the CPU on every digest. Other programs held about 6 GB of its memory.

| Batch | Open device, ms | Upload, ms | Kernel, ms | Two overlapped buffers, GiB/s | CPU, 8 threads, GiB/s |
|---:|---:|---:|---:|---:|---:|
| 8 MiB | 91 | 0.3 | 0.4 | 16.1 | 13.1 |
| 32 MiB | 66 | 1.4 | 0.2 | 16.8 | 17.7 |
| 64 MiB | 70 | 2.8 | 0.4 | 18.4 | 19.9 |
| 128 MiB | 97 | 5.6 | 0.9 | 18.8 | 21.4 |
| 256 MiB | 141 | 11.5 | 2.4 | 17.3 | 23.2 |

Whole commands on 1 GiB with eight workers, in milliseconds:

| Command | Fixed, CPU | Fixed, CUDA | Gear, CPU | Gear, CUDA |
|---|---:|---:|---:|---:|
| Initial commit | 1,407 | 1,329 | 1,740 | 2,089 |
| Changed commit | 632 | 679 | 885 | 835 |
| Unchanged commit | 132 | 236 | 150 | 249 |

The best case gained 6%, below the 15% that was the aim, and unchanged commits became slower. The transfer to the device is the limit, not the kernel, so `--device auto` stays on the CPU. GPU patching would have to move the old bytes as well, so it was not built.

[Hashing](cuda/windows-hash.jsonl) · [Commits](cuda/windows-commit-1GiB.jsonl) · [Scans](cuda/windows-scan-1GiB.jsonl)

## Clones and patch overhead

Seven versions of a 256 MiB file with one eight-byte edit per 256 KiB block used 1,879 MB as full copies and 270 MB in dvn. Rewriting the whole file each time gave the same figures. No available volume supports cloning, so the clone rows record only the refusal. A clone must allocate at least one cluster per edited block, 4 MiB per version here with 4 KiB clusters, against about 0.3 MB for dvn. [Results](clone/windows-ntfs.jsonl)

A sparse edit costs about 167 bytes per block: 83 in the pack, 48 in the index and 36 in the manifest. Packing descriptors together could remove most of the 83. The growth target does not need it.

## Pipelined encoder

This section and the next two predate parallel reads and cut reuse, so their unchanged-commit times are higher than current ones.

Median of ten runs on the 64 MiB sparse fixture, in milliseconds.

| Workers | Fixed, changed commit | Fixed, unchanged | Gear, changed commit | Gear, unchanged |
|---:|---:|---:|---:|---:|
| 1 | 154.8 | 32.9 | 188.6 | 55.8 |
| 2 | 115.3 | 22.0 | 143.5 | 45.4 |
| 4 | 83.5 | 22.2 | 114.6 | 46.6 |
| 8 | 90.7 | 22.2 | 108.6 | 47.7 |
| 16 | 87.2 | 24.1 | 110.1 | 50.2 |

At 1 GiB the median changed commit took 0.71 s (fixed) and 1.04 s (Gear) with eight workers. Single runs of the Gear case went from 2.55 s with one worker to 1.22 s with four and 0.95 s with eight, which is why the default stops at eight. An initial commit of random data is limited by writing and syncing the pack.

## Chunk size and delta depth

One byte inserted at the start of 64 MiB of random data, and 16 scattered eight-byte edits. The last column counts 36 bytes per manifest entry and 48 per index entry.

| Gear target | Median chunk | New chunks after insertion | New chunks after edits | References |
|---:|---:|---:|---:|---:|
| 64 KiB | 74 KiB | 38,154 | 1,492,703 | 70,896 |
| 128 KiB | 150 KiB | 38,154 | 2,783,891 | 34,272 |
| 256 KiB | 303 KiB | 285,365 | 6,135,395 | 17,304 |
| 1,024 KiB | 1,222 KiB | 2,328,754 | 17,371,198 | 4,536 |

Fixed blocks of every size re-store the whole file after the insertion. Smaller targets reuse more but multiply references, and patches already remove most of the cost of small edits. The 256 KiB target stays.

Seven generations of one eight-byte edit per 256 KiB block, fixed blocks, 64 MiB of random data:

| Policy | Repository growth | Restore of the tip, ms |
|---|---:|---:|
| Raw | 469,981,051 | 66 |
| Independent compression | 469,981,275 | 48 |
| Delta depth 1 | 366,019 | 66 |
| Delta depth 2 | 348,247 | 80 |

A thousand generations of eight-byte edits to one 256 KiB file now need 4,139,614 bytes of packs, against 87,623,500 before. The writer used to store a full chunk whenever the previous one had reached the depth limit. It now patches against a shallower ancestor.

## Other cases

The matrix covers every edit case at 16 MiB, plus moved intervals, a return to an earlier state, sorted rows and 4,096 small files. Returning to the earlier state added 164 bytes. Moving a quarter of the data between files and duplicating one of them added 2.4 MB. Adding a column re-stored everything, as expected for a physical change.

Committing the 4,096 small files took 14.4 s in the build of that time. Windows Defender scans each new file when it is first opened: a plain Python read of 2,000 such files took 8.0 s, and 0.2 s on the second pass.

[Fixed worker sweep](pipeline/windows-sparse-fixed.jsonl) · [Gear worker sweep](pipeline/windows-sparse-cdc.jsonl) · [1 GiB fixed](pipeline/windows-sparse-1GiB-fixed.jsonl) · [1 GiB Gear](pipeline/windows-sparse-1GiB-cdc.jsonl) · [1 GiB baselines, fixed](pipeline/windows-baseline-1GiB-fixed.jsonl) and [Gear](pipeline/windows-baseline-1GiB-cdc.jsonl) · [Chunk and policy sweep](pipeline/windows-sweep.jsonl) · [Same on CSV text](pipeline/windows-sweep-csv.jsonl) · [Case matrix](pipeline/windows-case-matrix.jsonl) · [1,000 generations](pipeline/windows-history-1000.jsonl)

Not measured: SATA SSDs, network volumes, cloning volumes, real Parquet or Stata files, 100 GiB of dense data, and a second physical machine.

## Earlier encoder and storage comparisons

These runs predate the pipelined encoder.

All rows below use the same 64 MiB SplitMix64 seed-42 fixture on a Core i5-13600K and NTFS, Windows build 26300. Each policy ran in fresh repositories, with two warmups followed by ten repetitions. A sparse edit complements eight bytes in each aligned 256 KiB block. The insertion adds one byte at offset zero. The rewrite replaces the whole file with independent generated bytes. For each comparison the generator and durability settings stayed fixed. The run order and OS cache were uncontrolled, so timing differences also include background load and caching. Commit payload and metadata growth are measured file lengths. The allocation column sums per-file filesystem allocation sizes and excludes directory blocks.

| Edit | Policy | Apparent growth, bytes | File allocation growth, bytes | Median changed commit, ms |
|---|---|---:|---:|---:|
| Sparse | Fixed, raw | 67,140,289 | 67,150,376 | 230.8 |
| Sparse | Fixed, compact | 43,472 | 53,800 | 176.4 |
| Sparse | Gear, compact | 30,607 | 33,320 | 225.8 |
| Insert | Fixed, compact | 67,140,650 | 67,150,624 | 176.0 |
| Insert | Gear, compact | 293,602 | 295,600 | 114.0 |
| Rewrite | Fixed, compact | 67,140,322 | 67,150,376 | 159.0 |

Each measured run deleted the working input, exported both versions and checked their independent whole-file digests. An identical recommit left storage sizes unchanged. Gear with compact storage is the new-repository default because it retained fewer bytes in both edit fixtures. Fixed remains available for applications dominated by aligned scans. The median 64 MiB read-and-scan time was 7.5 ms for fixed and 51.0 ms for Gear. Gear's observed p10, median and p90 chunk lengths were 130,235, 310,732 and 498,469 bytes.

In the fixed sparse workload, median no-op commit times for 1, 2, 4 and 8 hash workers were 31.1, 20.3, 20.4 and 21.8 ms. Initial commit times were 117.6, 136.0, 152.7 and 141.8 ms. This host's NTFS temporary volume returned Windows error 50 during the native block-clone probe. The portable pack backend ran throughout. The probe uses the platform's documented extent-duplication operation. [Windows block-clone API](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_duplicate_extents_to_file)

[Raw sparse runs](windows-raw-sparse.jsonl) · [Compact sparse runs](windows-compact-sparse.jsonl) · [Gear sparse runs](windows-cdc-sparse.jsonl) · [Rewrite runs](windows-compact-rewrite.jsonl) · [Fixed insertions](windows-insert-fixed.jsonl) · [Gear insertions](windows-insert-cdc.jsonl) · [Worker sweep](windows-hash-workers.jsonl) · [Fixed baselines](windows-baseline-fixed.jsonl) · [Gear baselines](windows-baseline-cdc.jsonl)

## Capacity and history checks

The 1 GiB sparse high-entropy fixture grew by 492,272 apparent repository bytes. The changed commit took 3.19 s. After deleting the input, exports of both revisions matched the generator digests. This was one Windows observation, with uncontrolled caching. [1 GiB run](windows-cdc-1GiB.jsonl)

A separate Windows test restored two revisions of a 4 GiB + 113 byte file with an edit crossing the 32-bit offset boundary. A 1 TiB + 17 byte manifest test built and traversed 4,194,305 chunk references and checked the final partial chunk. That test measured metadata capacity only.

A 1,000-generation history on Ubuntu under WSL used one 256 KiB fixture on tmpfs. Every generation complemented eight bytes at a seeded offset. The runner compacted every 100 generations, deleted the working input, verified the full repository and exported generations 0, 1, 500 and 1,000 against independently retained digests. [1,000-generation run](linux-history-1000.jsonl)

The eight additional 1 MiB Windows cases each completed the full commit, diff, export, revert, verify and GC workflow once. They cover boundary bytes, 1,000 distinct eight-byte fields, a stratified one-percent edit, removing a middle record, adding a four-byte column to fixed-width records, appending, truncating and replacing a contiguous interval. [Edit matrix](windows-edit-matrix.jsonl)

## Version 0.1 serial reference

The runner builds a new disposable repository for each repetition. Generation uses SplitMix64 from seed 42 and emits each u64 least-significant byte first. For every 256 KiB block it complements eight consecutive bytes at an offset selected by the generator state. A short final block complements up to eight bytes. The edit log records the offset, length and XOR mask. Raw whole-file BLAKE3 digests computed during generation are checked against both exports after deleting the working input. The runner checks the reverted file as well.

```sh
cargo build --release --workspace --locked
cargo run --release --locked -p dvn-bench -- run --case sparse --size 64MiB --seed 42 --threads 1 --device cpu > results.jsonl
cargo run --release --locked -p dvn-bench -- report --input results.jsonl
```

Use `generate` in place of `run` to retain the input, edited copy and edit log in the reported directory. The original reference runner capped each input at 1 GiB. The runner checks free space before generation and validates its ownership marker before removing a run directory. Two warmups precede ten measured repetitions by default. The runner includes CLI startup and sync calls in each timing and excludes fixture generation and independent digest checks.

## Windows x86-64 measurements

Intel Core i5-13600K, Windows build 26300, local NTFS, rustc 1.100.1, default Cargo release profile. Working data and repository occupied the same volume. Each run used a new 64 MiB fixture with freshly written data. Cache state, device traffic, peak RSS, filesystem allocation, drive model and power mode were unmeasured. The measured release binary was 676,352 bytes. The per-run data includes its digest.

| Command | Median ms | Min–max ms |
|---|---:|---:|
| Initial commit | 145.9 | 140.7–171.2 |
| Changed commit | 151.1 | 139.9–157.9 |
| Unchanged commit | 28.7 | 27.7–33.1 |
| Historical summary diff | 7.0 | 6.7–7.4 |
| Working positional diff | 121.9 | 121.3–126.1 |
| Export original after deletion | 94.5 | 91.6–108.1 |
| Verify after revert | 117.3 | 109.2–129.0 |

The generator changed 2,048 bytes across 256 blocks. Every block acquired a new ID. The changed commit wrote 67,108,864 bytes of raw payload. Pack framing added 9,272 bytes, the index added 12,344 bytes, manifests added 9,380 bytes and commit/state records added 341 bytes. Total apparent repository growth was 67,140,201 bytes. The unchanged recommit added zero bytes. The sparse-edit cost is the baseline for evaluating delta encoding.

[Ten measured runs](windows-fixed-64MiB.jsonl)
