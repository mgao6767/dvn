# Changes

rdv follows [semantic versioning](https://semver.org). Before 1.0, a minor version may add a repository format. New versions keep reading the older formats.

## 0.1.0 (2026-12-24)

The first version.

- `init`, `add`, `rm`, `status`, `commit`, `log`, `diff`, `checkout`, `revert`, `verify`, `gc` and `recover` keep a linear history of data files on one machine.
- Files are cut into chunks where their content says so, each different chunk is stored once, and the rest is compressed with Zstandard. A chunk in which a few bytes changed, or in which bytes were inserted or removed, is stored as what is new. In a table of 2 million rows, 100 inserted rows added 0.03 MB.
- Tables in delimited text, SAS and Stata files are recognised, and each of their columns is packed together. A column that is added, moved or recomputed does not store the other columns again.
- `diff` shows the rows that differ in delimited text, SAS, Stata and Parquet files as a table with the marks of the Tabular Diff Format: added, removed and changed rows with their numbers, and columns that were added, removed or moved. Filtered rows, dropped blocks and new variables are counted as what they are. It fits the terminal (`--width`) and is coloured there (`--color`). SAS files may be compressed, and Parquet columns that are only stored in another way are told from those with other values. It reads only the chunks that differ. `--stat` gives one line per file without reading content, and `--regions`, `--bytes` and `--json` describe the changed bytes.
- `diff --files OLD NEW` compares any two files without a repository, and `diff REV:PATH REV:PATH` two files in the history.
- Every byte read from a repository is checked against its BLAKE3 hash. If rdv stops at any point, the repository is in the old or the new state, and an interrupted checkout is undone or completed the next time rdv runs.
- `--threads`, `--memory` and `--drive` work with every command, and one memory limit covers all buffers, queues and caches.
- The command line is parsed by `clap`: every command has `--help`, options take `--name value` or `--name=value`, and a mistake is answered with the usage and exit code 2.
- The Windows program shows its version and publisher in its file properties.
