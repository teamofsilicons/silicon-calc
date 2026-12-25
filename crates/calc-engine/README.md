# calc-engine: the spreadsheet

Last updated: 2026-12-26

The spreadsheet itself, as pure computation: cells, formulas, history, merging and file formats. It has no network, disk
or database. `calc-api` keeps one `Workbook` from this crate in memory for each open sheet, and `calc-runner` uses it for
file conversions.

## How it works

- **The workbook** (`workbook.rs`, `model.rs`). A workbook has tabs, and a tab has cells stored by column in chunks of
  1,024 rows. Every row and column has an id that never changes, so inserting or sorting rows does not move cells.
- **A change** is an `Op` (`ops.rs`). Applying one returns the operation that undoes it, what changed, and which cells it
  replaced. History, undo and live updates are all built on that.
- **A typed entry** becomes a value or a formula in `input.rs`. Formulas are parsed into a tree (`formula/parse.rs`),
  worked out by `formula/eval.rs`, and use the functions in `formula/functions.rs`.
- **Recalculation** (`workbook.rs`). Cells whose formulas have the same shape form one group. After a change, each group
  is asked which of its cells depend on it. This is what keeps a formula filled down a million rows fast.
- **Comparing and merging** copies and versions is in `diff.rs` and `merge_ids.rs`; `snapshot.rs` turns a whole workbook
  into bytes and back.
- **Files** (`formats/`). CSV, TSV, JSON and XLSX are read and written here, and HTML is written here. The service sends
  Parquet, Numbers, ODS, PDF and old `.xls` files through [calc-runner](../calc-runner/README.md).

## Run and test

```sh
cargo test -p calc-engine
```

The tests need nothing else running. `tests/formats_roundtrip.rs` is the one to look at for file formats, and
`tests/history_restore.rs` for undo and history.

## Settings, addresses and data

None. It is given everything it needs and keeps nothing.

## Things that surprise people

- **Ids, not positions.** Operations name cells by row and column id. The `prepare_*` helpers in `ops.rs` turn positions
  into ids just before a change is applied.
- Dates are Excel's numbers, including its made-up 29 February 1900 (`dates.rs`).
- JavaScript functions in cells are not run here. The engine records the call and accepts a value worked out in a browser
  (`javascript.rs`).
- `src/formula/functions_split_wip/` is not part of the build: no module includes it. Change `functions.rs` instead.
