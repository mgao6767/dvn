# Contributing

Thank you for helping. dvn holds other people's data, so correctness comes first, then storage, then speed.

## What belongs in dvn

dvn gives data files exact versions, as Git does for code. Four rules follow from that. Use them to decide whether a change belongs.

1. **The ID is the product.** The ID of a file depends on its bytes alone. The data ID includes the paths too. A restored byte that does not match its ID is an error. Chance may decide how much work dvn does, never what it accepts. Keep the [file and data IDs](FORMAT.md#file-and-data-ids) independent of the storage and chunk profile. Old citations must still work.
2. **A commit is a reflex.** Its cost in time and space should follow the size of the change, not the size of the data. A change made for speed or space needs a measurement that shows the gain. dvn still reads every tracked byte at a commit. Skipping unchanged data is welcome only if it cannot miss a change.
3. **Your files stay as they are.** dvn works with the files that other programs write, in any format, and gives the same bytes back. It will not need a format of its own. Knowledge of a format belongs in an optional reader on top, which may report rows and columns but cannot change an ID or a stored byte.
4. **Nothing to set up, nothing to outgrow.** dvn is one executable without a server or an account. Later versions read every older repository, and [FORMAT.md](FORMAT.md) says enough to recover the data without dvn.

The [README](README.md#before-you-rely-on-it) lists what users can do today and what comes next, in order.

## Set up

You need stable Rust 1.100 or later and a C compiler. On Windows, use the MSVC toolchain.

```sh
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Continuous integration runs the same commands on Windows, Linux and macOS.

Let the tests finish before building the CLI in the same profile and target directory. The integration tests run a copy of dvn with simulated failures enabled. A normal build can replace it while the tests are running. For a concurrent build, use a separate target directory such as `cargo build --release --target-dir target/bench`.

| Directory | Contents |
|---|---|
| `dvn-core` | The engine: chunking, packs, transactions, diff, garbage collection |
| `dvn-cli` | The `dvn` command, and tests that run it as a real process |
| `dvn-bench` | The benchmark runner |
| `dvn-cuda` | An experimental GPU hasher, not part of normal builds |

## Rules for changes

- **Stored data must stay readable.** Do not change the existing fixtures in `dvn-core/tests/fixtures` and `dvn-cli/tests/fixtures`, or how IDs are computed. A new way to store data needs a new header, a section in [FORMAT.md](FORMAT.md) and a pinned example in a test.
- **Git and dvn work in any order.** `dvn-cli/tests/mixed` sets a project up in every order and then runs long mixed series of commands of both, drawn from fixed seeds. After each command the history must be whole and Git must have taken nothing of it. Try more seeds after a change to anything that Git touches: `DVN_MIXED=1000-1100 cargo test --release -p dvn-cli --test git more_mixed -- --ignored`.
- **A reader meets any file.** `dvn-cli/tests/damaged` cuts, overwrites and stretches a file of every format, and no reader may panic, hang or answer differently the second time. A new reader adds its format to that list. More cases after a change to a reader: `DVN_DAMAGED=1000-3000 cargo test --release -p dvn-cli --test tables more_damaged -- --ignored`.
- **A crash must be safe at every step.** Add a stop point and a test when you change what is written, or in which order.
- **IDs and restored files do not depend on threads, memory, drive or CPU.** Commands stay within `--memory`.
- **Output is a promise.** [docs/interface.md](docs/interface.md) says what may change. The tests compare the output of every command with the files in `dvn-cli/tests/contract`. If you mean to change it, run them once with `DVN_BLESS=1`, read the difference in those files, and note it in the change log.
- **A reader agrees with other programs.** `python scripts/crosscheck.py target/release/dvn --require-all` writes files of every format with established libraries and with R, and compares every cell that `dvn show --json` gives with what the library reads. It also takes the files of Stata, SAS and SPSS that installed packages of R bring along, and with `--native DIR` every such file below a folder: nothing is fetched. A new reader or a new type adds its cases there. Every difference fails the run. Where a library loses information, check the stored value independently and explain the rule beside the check.
- **Measure speed claims.** Use release builds, compare with the previous version on the same drive, and repeat the runs. [benchmarks/README.md](benchmarks/README.md) has the procedure.
- **Use established crates for solved problems.** A well-tested crate is better than our own version of the same thing. The command uses `blake3`, `zstd-safe`, `clap` and, on Unix, `libc`. `parquet` decodes Parquet pages, which `snap`, `flate2`, `brotli-decompressor`, `lz4_flex` and `zstd-safe` unpack. `zstd-safe` builds the Zstandard C library, so building dvn needs a C compiler. A new dependency needs a licence that fits and a notice in the packages, which `scripts/package.py` checks.

For a larger change, please open an issue first. Keep a pull request to one topic, and add an entry to [CHANGELOG.md](CHANGELOG.md) if users will notice it.

The workflow `Deep checks` runs both with new cases every week, on Linux and Windows, and the comparison of rows under Miri. Each system runs the same 600 mixed Git and dvn cases. The test reports all failing seeds. To repeat one, set both ends of `DVN_MIXED` to that seed, for example `2653-2653`. It can also be started by hand on GitHub. The same workflow [fuzzes the readers](fuzz/README.md) of `show` and `diff` for half an hour.

## Releases

1. Set the version in `Cargo.toml`, run `cargo check` to update `Cargo.lock`, and date its section in [CHANGELOG.md](CHANGELOG.md), which becomes the release notes.
2. Run the Release workflow by hand if packaging changed. It builds every package and publishes nothing.
3. Push a tag such as `v0.1.0`. The workflow builds the packages, publishes them and installs them on Windows, Linux and macOS. It also sends the wheels to PyPI if the repository variable `PYPI` is `true`. Wheels of a release that never reached PyPI go there by starting the workflow by hand with the tag in its field `pypi`.
4. Copy `dvn.rb` of the release over `Formula/dvn.rb` in [mgao6767/homebrew-dvn](https://github.com/mgao6767/homebrew-dvn), and open a pull request in [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs) that adds the three `mgao6767.dvn*.yaml` files of the release as `manifests/m/mgao6767/dvn/VERSION/`.

By contributing you agree that your work is licensed under the [MIT License](LICENSE).
