//! Starts the Silicon Calc service, or one of its commands.

use anyhow::Context as _;
use calc_api::config::{self, Config};
use tracing_subscriber::EnvFilter;

const USAGE: &str = "\
calc-api [serve]            answer requests until SIGTERM
calc-api migrate            bring the database to what this version needs; once before an update
calc-api move-data [DIR]    copy the files of CALC_BLOB_DIR (or DIR) to the bucket CALC_FILES_BUCKET and check them
                            against the database; changes nothing in the folder or the database, can run again

All settings come from the environment: see .env.example.";

fn main() -> anyhow::Result<()> {
    // Started by itself, inside the box for file converters: without settings, log or threads of its own.
    if std::env::args().nth(1).as_deref() == Some(calc_runner::READ_PARQUET) {
        return Ok(calc_runner::read_parquet()?);
    }
    let filter =
        EnvFilter::try_from_env("CALC_LOG").unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn"));
    let log = tracing_subscriber::fmt().with_env_filter(filter);
    if std::env::var("CALC_LOG_FORMAT").as_deref() == Ok("json") {
        log.json()
            .flatten_event(true)
            .with_current_span(false)
            .init();
    } else {
        log.init();
    }
    // In a pod the program sees every core of the server, so the number is a setting and not counted.
    let threads = config::threads()?;
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .enable_all()
        .build()?
        .block_on(run())
}

async fn run() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] | ["serve"] => calc_api::serve(Config::from_env()?).await,
        ["migrate"] => {
            calc_api::db::migrate(&config::database_url()?)
                .await
                .context("migrating the database")?;
            tracing::info!("the database is ready for this version");
            Ok(())
        }
        ["move-data"] => calc_api::move_data::run(&config::blob_dir()).await,
        ["move-data", dir] => calc_api::move_data::run(std::path::Path::new(dir)).await,
        ["help" | "--help" | "-h"] => {
            println!("{USAGE}");
            Ok(())
        }
        _ => anyhow::bail!("unknown command: {}\n\n{USAGE}", args.join(" ")),
    }
}
