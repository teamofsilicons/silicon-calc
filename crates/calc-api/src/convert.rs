//! The one place where a file conversion starts, for opening files and for downloads. CSV, TSV, JSON and XLSX are
//! read and written in this process, and Parquet is written here. LibreOffice, Python and DuckDB open files from strangers
//! for XLS, ODS, PDF and Numbers and to read Parquet: they run only inside a sandbox (`calc-runner`), and where none works
//! they answer clearly that they can't run here.
use std::time::Duration;

use calc_engine::{
    Workbook,
    formats::{ExportOptions, Format, ImportOptions, Imported},
};
use calc_runner::{RunError, Runner, RunnerConfig, SandboxMode};
use serde_json::json;

use crate::{
    config::Config,
    error::{ApiError, ApiResult},
    state::AppState,
    turns::{CONVERTER, Turn},
};

/// How long a conversion waits for its turn. With the 100 seconds it may take itself, and the time to read and write the
/// sheet, it must fit into `max_request_seconds` in deploy/pod.yaml, and that into `STOP_WITHIN`.
const PATIENCE: Duration = Duration::from_secs(60);

/// Waits until this format may be converted. What needs no process of its own never waits. Ask before the sheet is copied
/// for it: whoever waits should need no memory.
pub(crate) async fn turn(
    state: &AppState,
    format: Format,
    opening: bool,
) -> ApiResult<Option<Turn>> {
    let boxed = matches!(
        format,
        Format::Xls | Format::Ods | Format::Numbers | Format::Pdf
    );
    if !boxed && !(opening && format == Format::Parquet) {
        return Ok(None);
    }
    let turn = Turn::take(&state.db, CONVERTER, PATIENCE).await?;
    if turn.is_none() {
        let mut busy = ApiError::unavailable(
            "Calc is busy converting other files.",
            "Try again in a minute. CSV and XLSX don't have to wait.",
        );
        busy.retry_after = Some(30);
        return Err(busy);
    }
    Ok(turn)
}

fn runner(cfg: &Config) -> Runner {
    let python = if cfg.runner_python == "python3" {
        let local = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.dev/runner-venv/bin/python");
        if local.exists() {
            local.to_string_lossy().into_owned()
        } else {
            cfg.runner_python.clone()
        }
    } else {
        cfg.runner_python.clone()
    };
    let mut config = RunnerConfig::new(
        python,
        SandboxMode::parse(&cfg.code_sandbox).unwrap_or(SandboxMode::Auto),
    );
    config.limits.timeout = cfg.code_timeout.min(Duration::from_secs(100));
    Runner::new(config)
}

fn runner_error(error: RunError) -> ApiError {
    ApiError::unprocessable("code_failed", error.message, error.hint)
        .with_details(json!({"stderr":error.stderr,"stdout":error.stdout,"line":error.line}))
}

/// Says once, at start, whether the converters' sandbox works here. Nothing else depends on it.
pub(crate) fn check(cfg: &Config) {
    let runner = runner(cfg);
    tokio::task::spawn_blocking(move || match runner.sandbox_name() {
        Ok(name) => tracing::info!(
            sandbox = name,
            "XLS, ODS, PDF, Numbers and Parquet conversions can run here"
        ),
        Err(e) => {
            tracing::warn!(reason = %e.message, "XLS, ODS, PDF and Numbers conversions and opening Parquet can't run here; everything else works")
        }
    });
}

/// Reads a file into tabs. Work in the background stops waiting for its turn when this copy stops: another copy does it.
pub(crate) async fn open(
    state: &AppState,
    bytes: Vec<u8>,
    name: String,
    background: bool,
) -> ApiResult<Imported> {
    let runner = runner(&state.cfg);
    let (format, bytes, name) =
        tokio::task::spawn_blocking(move || (Format::detect(&name, &bytes), bytes, name))
            .await
            .map_err(ApiError::internal)?;
    let format = format.ok_or_else(|| {
        ApiError::unprocessable(
            "unknown_format",
            "The file format could not be recognized.",
            "Choose CSV, TSV, XLSX, XLS, ODS, Numbers, JSON or Parquet.",
        )
    })?;
    let turn = if !format.can_open() {
        None
    } else if background {
        tokio::select! {
            turn = turn(state, format, true) => turn?,
            _ = state.stopping.wait_begun() => return Err(ApiError::restarting()),
        }
    } else {
        turn(state, format, true).await?
    };
    tokio::task::spawn_blocking(move || {
        // It ends with the conversion, not with the request: LibreOffice goes on when whoever asked is gone.
        let _turn = turn;
        if !format.can_open() {
            return Err(ApiError::unprocessable(
                "unsupported_format",
                "PDF and HTML can only be downloaded.",
                "Open a spreadsheet or data file instead.",
            ));
        }
        let mut imported = runner
            .import_file(format, &bytes, &ImportOptions::default())
            .map_err(runner_error)?;
        for note in &imported.notes {
            if let Some((_, content)) = imported.tabs.get_mut(note.tab) {
                content.rows = content.rows.max(note.row.saturating_add(1));
                content.cols = content.cols.max(note.col.saturating_add(1));
            }
        }
        if imported.tabs.is_empty() {
            return Err(ApiError::unprocessable(
                "empty_file",
                "This file has no tabs.",
                "Choose a file containing a table.",
            ));
        }
        if matches!(format, Format::Csv | Format::Tsv | Format::Parquet)
            && imported.tabs.len() == 1
            && let Some(stem) = std::path::Path::new(&name)
                .file_stem()
                .and_then(|s| s.to_str())
        {
            imported.tabs[0].0 = stem.to_owned();
        }
        Ok(imported)
    })
    .await
    .map_err(ApiError::internal)?
}

/// Writes a workbook as a file, with the turn from `turn`.
pub(crate) async fn save(
    state: &AppState,
    wb: Workbook,
    format: Format,
    options: ExportOptions,
    turn: Option<Turn>,
) -> ApiResult<Vec<u8>> {
    let runner = runner(&state.cfg);
    tokio::task::spawn_blocking(move || {
        let _turn = turn;
        runner.export_file(&wb, format, &options)
    })
    .await
    .map_err(ApiError::internal)?
    .map_err(runner_error)
}
