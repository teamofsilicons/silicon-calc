# calc-runner: file conversions

Last updated: 2026-12-26

Converts the file formats that the engine doesn't handle alone: Parquet, Apple Numbers, ODS, PDF and old `.xls` files. Only `calc-api` uses it. It never runs code from a sheet or from an account.

## How it works

1. `calc-api` makes a `Runner` with a `RunnerConfig` (`src/lib.rs`) and calls it from a thread that may block.
2. **Parquet** goes through DuckDB, with a new in-memory database each time (`duck.rs`): writing in this process, reading
   in a second process of the same program inside the sandbox (`parquet.rs`), because the files come from strangers. A tab or
   range is read as a table whose first row holds the column names (`table.rs`, `values.rs`).
3. **ODS, `.xls` and PDF** go through LibreOffice (`convert.rs`), with an `.xlsx` in between: LibreOffice turns the file
   into one that the engine reads, or turns the engine's into the format asked for. PDF can only be written.
4. **Numbers** goes through the fixed Python program in [runner](../../runner/README.md).
5. LibreOffice, Python and the Parquet reader run as separate processes in a sandbox (`sandbox.rs`): `sandbox-exec` on macOS, `bwrap` on
   Linux, and in containers, where `bwrap` is refused, the box of [`crates/confine`](../confine/src/lib.rs). They have no internet access and write only to a private folder that is deleted afterwards.

By default a conversion may take 100 seconds, 2 GB of memory and 8 GB of disk. In the box of `crates/confine` it is 1.25 GB of memory for
LibreOffice with all its processes, 2 GB for Python and 1.5 GB of disk, and one conversion runs at a time.

## Run and test

```sh
scripts/setup-runner.sh        # once: Python in .dev/runner-venv
export CALC_RUNNER_PYTHON="$PWD/.dev/runner-venv/bin/python"
cargo test -p calc-runner
CALC_CODE_SANDBOX=landlock cargo test -p calc-runner   # Linux: the same in the box for containers
```

LibreOffice must be installed, or its tests fail. On Linux, `bubblewrap` is needed too.

## Settings

| Setting | What it is |
| --- | --- |
| `CALC_RUNNER_PYTHON` | The Python with the packages in `runner/requirements.txt` |
| `CALC_RUNNER_LIBREOFFICE` | The `soffice` program, when it is not in a usual place |
| `CALC_CODE_SANDBOX` | `auto`, `macos`, `bwrap`, `landlock` for containers, or `off` for local work only |
| `CALC_RUNNER_NUMBERS_ENABLE` | `1` uses the Apple Numbers app on a Mac. Never on a server |

It calls no other service and keeps no data.

## Things that surprise people

- "Code" and "run" in the names come from the time when commands ran on the server. They no longer do.
- A Numbers file with formulas can't be written on Linux. It fails with a clear message, and Excel keeps the formulas.
- `.xls` holds at most 65,536 rows and 256 columns.
- The first build is slow, because DuckDB is compiled from source.
