//! The one place where a file conversion starts, for opening files and for downloads. CSV, TSV, JSON, XLSX and Parquet are
//! read and written in this process. XLS, ODS, PDF and Numbers need LibreOffice or Python, which open files from strangers:
//! they run only inside a sandbox (`calc-runner`), and where none works they answer clearly that they can't run here.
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
};

fn runner(cfg: &Config) -> Runner {
    let python = if cfg.runner_python == "python3" {
        let local = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.dev/runner-venv/bin/python");
        if local.exists() { local.to_string_lossy().into_owned() } else { cfg.runner_python.clone() }
    } else {
        cfg.runner_python.clone()
    };
    let mut config = RunnerConfig::new(python, SandboxMode::parse(&cfg.code_sandbox).unwrap_or(SandboxMode::Auto));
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
        Ok(name) => tracing::info!(sandbox = name, "XLS, ODS, PDF and Numbers conversions can run here"),
        Err(e) => tracing::warn!(reason = %e.message, "XLS, ODS, PDF and Numbers conversions can't run here; everything else works"),
    });
}

/// Reads a file into tabs.
pub(crate) async fn open(state: &AppState, bytes: Vec<u8>, name: String) -> ApiResult<Imported> {
    let runner = runner(&state.cfg);
    tokio::task::spawn_blocking(move || {
        let format = Format::detect(&name, &bytes).ok_or_else(|| {
            ApiError::unprocessable(
                "unknown_format",
                "The file format could not be recognized.",
                "Choose CSV, TSV, XLSX, XLS, ODS, Numbers, JSON or Parquet.",
            )
        })?;
        if !format.can_open() {
            return Err(ApiError::unprocessable(
                "unsupported_format",
                "PDF and HTML can only be downloaded.",
                "Open a spreadsheet or data file instead.",
            ));
        }
        let mut imported = runner.import_file(format, &bytes, &ImportOptions::default()).map_err(runner_error)?;
        for note in &imported.notes {
            if let Some((_, content)) = imported.tabs.get_mut(note.tab) {
                content.rows = content.rows.max(note.row.saturating_add(1));
                content.cols = content.cols.max(note.col.saturating_add(1));
            }
        }
        if imported.tabs.is_empty() {
            return Err(ApiError::unprocessable("empty_file", "This file has no tabs.", "Choose a file containing a table."));
        }
        if matches!(format, Format::Csv | Format::Tsv | Format::Parquet)
            && imported.tabs.len() == 1
            && let Some(stem) = std::path::Path::new(&name).file_stem().and_then(|s| s.to_str())
        {
            imported.tabs[0].0 = stem.to_owned();
        }
        Ok(imported)
    })
    .await
    .map_err(ApiError::internal)?
}

/// Writes a workbook as a file.
pub(crate) async fn save(state: &AppState, wb: Workbook, format: Format, options: ExportOptions) -> ApiResult<Vec<u8>> {
    let runner = runner(&state.cfg);
    tokio::task::spawn_blocking(move || runner.export_file(&wb, format, &options)).await.map_err(ApiError::internal)?.map_err(runner_error)
}
