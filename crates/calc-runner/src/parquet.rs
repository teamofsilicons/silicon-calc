//! Reading Parquet. DuckDB is a large C++ library and the files come from strangers, so it reads them in a process of its
//! own, inside the box: only its scratch folder, no network, an empty environment, and limits.

use std::path::Path;

use crate::{
    OutColumn, RunError, Runner, Scratch,
    duck::{Duck, Settings, quote_literal},
    sandbox::{self, Spawn, Stop},
};

/// What a program gets as its only argument when it is to call `read_parquet` and nothing else.
pub const READ_PARQUET: &str = "read-parquet";
const INPUT: &str = "input.parquet";
const OUTPUT: &str = "output.columns";
/// The options `read_parquet` needs, which `Runner::parquet` leaves beside the file.
const OPTIONS: &str = "options.json";

type Columns = Result<(Vec<OutColumn>, u64), RunError>;

#[derive(serde::Deserialize, serde::Serialize)]
struct Options {
    threads: usize,
    memory_bytes: u64,
    result_cells: u64,
    seconds: u64,
}

/// The process inside the box: reads the file in the current folder and leaves its columns there.
pub fn read_parquet() -> std::io::Result<()> {
    let found = read();
    // With names. Without them an empty value can be written, but not read again.
    let bytes = rmp_serde::to_vec_named(&found).map_err(std::io::Error::other)?;
    std::fs::write(OUTPUT, bytes)
}

fn read() -> Columns {
    let options: Options =
        serde_json::from_slice(&std::fs::read(OPTIONS)?).map_err(RunError::internal)?;
    let here = std::env::current_dir()?;
    let db = Duck::open(&Settings {
        files: true,
        threads: options.threads,
        memory_bytes: options.memory_bytes,
        spill_dir: &here.join("tmp"),
    })?;
    db.query(
        &format!(
            "SELECT * FROM read_parquet({})",
            quote_literal(&here.join(INPUT).to_string_lossy())
        ),
        None,
        options.result_cells,
        std::time::Duration::from_secs(options.seconds),
    )
}

impl Runner {
    /// Reads `input.parquet` in the scratch folder.
    pub(crate) fn parquet(&self, scratch: &Scratch) -> Columns {
        let limits = &self.cfg.limits;
        let options = Options {
            threads: limits.threads,
            // The columns are held beside what DuckDB uses.
            memory_bytes: limits.memory_bytes / 2,
            result_cells: limits.result_cells,
            seconds: limits.timeout.as_secs().max(1),
        };
        let options = serde_json::to_vec(&options).map_err(RunError::internal)?;
        std::fs::write(scratch.path.join(OPTIONS), options)?;
        let (program, args) = self
            .cfg
            .parquet
            .split_first()
            .ok_or_else(|| RunError::internal("this program doesn't know its own path"))?;
        let program = Path::new(program).canonicalize()?;
        let folder = |path: &Path| path.to_string_lossy().into_owned();
        let spawn = Spawn {
            program: program.clone(),
            args: args.to_vec(),
            env: vec![
                ("HOME".into(), folder(&scratch.path)),
                ("TMPDIR".into(), folder(&scratch.path.join("tmp"))),
                ("TZ".into(), "UTC".into()),
                // Else DuckDB looks in /proc for the memory it may use. The box for containers refuses that,
                // and DuckDB then ends the whole process instead of saying so.
                (
                    "SLURM_MEM_PER_NODE".into(),
                    format!("{}M", limits.memory_bytes >> 20),
                ),
            ],
            scratch: &scratch.path,
            folder: scratch.folder.as_ref(),
            read: vec![program.clone()],
            exec: vec![program],
            limits,
            // DuckDB reserves more than it uses. What it uses is watched.
            address_space: false,
            desktop_converter: false,
        };
        let ended = sandbox::run(&self.sandbox()?, &spawn, &mut |_| b"{}".to_vec())?;
        let failed = match ended.stop {
            Some(Stop::Timeout) => "The Parquet file took too long to read.",
            Some(Stop::Memory) => "The Parquet file needs more memory than a conversion may use.",
            Some(Stop::Disk) => "The Parquet file needs more space than a conversion may use.",
            None => "The Parquet file could not be read.",
        };
        let failed = RunError::failed(failed, "Check the file, or try a smaller one.")
            .with_output(ended.stdout.clone(), ended.stderr.clone());
        if !ended.success() {
            return Err(failed);
        }
        let Ok(bytes) = std::fs::read(scratch.path.join(OUTPUT)) else {
            return Err(failed);
        };
        rmp_serde::from_slice::<Columns>(&bytes).map_err(RunError::internal)?
    }
}
