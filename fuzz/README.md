# Fuzzing the readers

`show` and `diff` read files that anyone may have written. These two targets feed them
bytes that a fuzzer grows from real files of every format, and fail if a reader panics,
takes longer than a minute or takes more memory than the limit.

It needs Linux or macOS, a nightly compiler and [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz):

```sh
cargo install cargo-fuzz
# One small file of every format, as the tests make them, to start from.
RDV_SEEDS=$PWD/fuzz/corpus cargo test --release -p rdv-cli --test tables write_the_seeds -- --ignored
cargo +nightly fuzz run show -- -max_total_time=600 -timeout=60 -rss_limit_mb=4096
cargo +nightly fuzz run diff -- -max_total_time=600 -timeout=60 -rss_limit_mb=4096
```

A failure leaves the input in `fuzz/artifacts`. `cargo +nightly fuzz run show FILE` runs it
again. The [deep checks](../CONTRIBUTING.md) do this every week.
