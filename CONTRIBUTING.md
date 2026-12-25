# Contributing

Thank you for helping. rdv holds other people's data, so correctness comes first, then storage, then speed.

## What belongs in rdv

rdv gives data files exact versions, as Git does for code. Four rules follow from that. Use them to decide whether a change belongs.

1. **The ID is the product.** The ID of a file or a folder should depend on its bytes and nothing else: not the computer, the settings, the number of threads or the time. A restored byte that does not match its ID is an error. Chance may decide how much work rdv does, never what it accepts. Today `--profile` still changes file IDs, and only commit IDs are shown, which include the time and the message. Closing that gap is the first open task.
2. **A commit is a reflex.** Its cost in time and space should follow the size of the change, not the size of the data. A change made for speed or space needs a measurement that shows the gain. rdv still reads every tracked byte at a commit. Skipping unchanged data is welcome only if it cannot miss a change.
3. **Your files stay as they are.** rdv works with the files that other programs write, in any format, and gives the same bytes back. It will not need a format of its own. Knowledge of a format belongs in an optional reader on top, which may report rows and columns but cannot change an ID or a stored byte.
4. **Nothing to set up, nothing to outgrow.** rdv is one executable without a server or an account. Later versions read every older repository, and [FORMAT.md](FORMAT.md) says enough to recover the data without rdv.

The [README](README.md#before-you-rely-on-it) lists what users can do today and what comes next, in order.

## Set up

You need stable Rust 1.100 or later and a C compiler. On Windows, use the MSVC toolchain.

```sh
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Continuous integration runs the same commands on Windows, Linux and macOS.

| Directory | Contents |
|---|---|
| `rdv-core` | The engine: chunking, packs, transactions, diff, garbage collection |
| `rdv-cli` | The `rdv` command, and tests that run it as a real process |
| `rdv-bench` | The benchmark runner |
| `rdv-cuda` | An experimental GPU hasher, not part of normal builds |

## Rules for changes

- **Stored data must stay readable.** Do not change the existing fixtures in `rdv-core/tests/fixtures` and `rdv-cli/tests/fixtures`, or how IDs are computed. A new way to store data needs a new header, a section in [FORMAT.md](FORMAT.md) and a pinned example in a test.
- **Git and rdv work in any order.** `rdv-cli/tests/mixed` sets a project up in every order and then runs long mixed series of commands of both, drawn from fixed seeds. After each command the history must be whole and Git must have taken nothing of it. Try more seeds after a change to anything that Git touches: `RDV_MIXED=1000-1100 cargo test --release -p rdv-cli --test git more_mixed -- --ignored`.
- **A reader meets any file.** `rdv-cli/tests/damaged` cuts, overwrites and stretches a file of every format, and no reader may panic, hang or answer differently the second time. A new reader adds its format to that list. More cases after a change to a reader: `RDV_DAMAGED=1000-3000 cargo test --release -p rdv-cli --test tables more_damaged -- --ignored`.
- **A crash must be safe at every step.** Add a stop point and a test when you change what is written, or in which order.
- **IDs and restored files do not depend on threads, memory, drive or CPU.** Commands stay within `--memory`.
- **Output is a promise.** [docs/interface.md](docs/interface.md) says what may change. The tests compare the output of every command with the files in `rdv-cli/tests/contract`. If you mean to change it, run them once with `RDV_BLESS=1`, read the difference in those files, and note it in the change log.
- **Measure speed claims.** Use release builds, compare with the previous version on the same drive, and repeat the runs. [benchmarks/README.md](benchmarks/README.md) has the procedure.
- **Use established crates for solved problems.** A well-tested crate is better than our own version of the same thing. The command uses `blake3`, `zstd-safe`, `clap` and, on Unix, `libc`. `parquet` decodes Parquet pages, which `snap`, `flate2`, `lz4_flex` and `zstd-safe` unpack. `zstd-safe` builds the Zstandard C library, so building rdv needs a C compiler. A new dependency needs a licence that fits and a notice in the packages, which `scripts/package.py` checks.

For a larger change, please open an issue first. Keep a pull request to one topic, and add an entry to [CHANGELOG.md](CHANGELOG.md) if users will notice it.

The workflow `Deep checks` runs both with new cases every week, on Linux and Windows, and the comparison of rows under Miri. It can also be started by hand on GitHub. The same workflow [fuzzes the readers](fuzz/README.md) of `show` and `diff` for half an hour.

## Releases

1. Set the version in `Cargo.toml`, run `cargo check` to update `Cargo.lock`, and date its section in [CHANGELOG.md](CHANGELOG.md), which becomes the release notes.
2. Run the Release workflow by hand if packaging changed. It builds every package and publishes nothing.
3. Push a tag such as `v0.1.0`. The workflow builds the packages, publishes them and installs them on Windows, Linux and macOS.

By contributing you agree that your work is licensed under the [MIT License](LICENSE).
