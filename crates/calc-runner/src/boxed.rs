//! Starts a converter in the box of `crates/confine` (Landlock and a seccomp filter): for containers, where `bwrap` is
//! refused. The box is for Linux only.

#[cfg(not(target_os = "linux"))]
pub(crate) use elsewhere::{check, run};
#[cfg(target_os = "linux")]
pub(crate) use linux::{check, run};

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        os::unix::process::ExitStatusExt as _,
        path::PathBuf,
        sync::{Mutex, OnceLock, PoisonError},
    };

    use confine::{Confined, Error, Limits};
    use tokio::runtime::{Builder, Runtime};

    use crate::{
        RunError,
        sandbox::{Finished, Spawn, Stop},
    };

    /// What converters may read besides the system's programs and what a `Spawn` names: who the users are, which
    /// LibreOffice asks for when it makes its profile, and where its settings and the fonts are.
    const SETTINGS: [&str; 7] = [
        "/etc/passwd",
        "/etc/group",
        "/etc/nsswitch.conf",
        "/etc/alternatives",
        "/etc/libreoffice",
        "/etc/fonts",
        "/var/cache/fontconfig",
    ];

    /// How LibreOffice says that it wants to be started again, which its starter `soffice` would do.
    const START_AGAIN: i32 = 81;

    /// The box works with Tokio, and converters are started from threads that may wait. So it gets a thread of its own,
    /// which also tidies up after a converter that was stopped.
    fn runtime() -> &'static Runtime {
        static RUNTIME: OnceLock<Runtime> = OnceLock::new();
        RUNTIME.get_or_init(|| {
            Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("converters")
                .enable_all()
                .build()
                .expect("a thread for the converters")
        })
    }

    fn unavailable(error: &Error) -> RunError {
        RunError::unavailable(
            format!("XLS, ODS, PDF, Numbers and Parquet files can't be opened here: {error}."),
            "Use XLSX, CSV, TSV or JSON.",
        )
    }

    /// Tries the box: a program must work inside it and must not be able to read a file outside it.
    pub(crate) fn check() -> Result<(), RunError> {
        runtime()
            .block_on(confine::check())
            .map_err(|e| unavailable(&e))
    }

    pub(crate) fn run(spawn: &Spawn<'_>) -> Result<Finished, RunError> {
        // One at a time, so that the memory of one converter is all they need together. The others wait.
        static TURN: Mutex<()> = Mutex::new(());
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);

        let folder = spawn
            .folder
            .cloned()
            .ok_or_else(|| RunError::internal("the box didn't make this folder"))?;
        let mut read = confine::system_files();
        read.extend(SETTINGS.map(PathBuf::from));
        read.extend(spawn.read.iter().chain(&spawn.exec).cloned());
        // LibreOffice reserves far more memory than it uses and starts short-lived helpers, so only what they all really use
        // together counts. Python starts nothing, so its limit is what it may reserve.
        // DuckDB starts nothing either, but reserves more than it uses.
        // `memory_limit` in deploy/pod.yaml must leave room for the server beside LibreOffice.
        let largest = if spawn.desktop_converter {
            1280 << 20
        } else {
            2 << 30
        };
        let most = spawn.limits.memory_bytes.min(largest);
        let fitting = if spawn.desktop_converter {
            Limits::office()
        } else {
            Limits {
                processes: 1,
                memory: if spawn.address_space { most } else { 16 << 30 },
                ..Limits::default()
            }
        };
        // Large sheets need most of it for what LibreOffice writes on the way. `tmp` in deploy/pod.yaml must be larger.
        let space = spawn.limits.scratch_bytes.min(1536 << 20);
        let run = Confined {
            program: spawn.program.clone().into(),
            args: spawn.args.clone(),
            read,
            folder,
            env: spawn
                .env
                .iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
            limits: Limits {
                time: spawn.limits.timeout,
                together: most,
                file: space,
                folder: space,
                output: spawn.limits.output_bytes,
                ..fitting
            },
        };
        let ended = runtime().block_on(async {
            let mut ended = run.clone().run(None).await;
            if matches!(&ended, Ok(output) if output.status.code() == Some(START_AGAIN)) {
                ended = run.run(None).await;
            }
            ended
        });
        let stopped = |stop: Stop, why: String| Finished {
            code: None,
            signal: None,
            stop: Some(stop),
            stdout: String::new(),
            stderr: why,
        };
        match ended {
            Ok(output) => Ok(Finished {
                code: output.status.code(),
                signal: output.status.signal(),
                stop: None,
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            }),
            Err(error @ Error::TooLong) => Ok(stopped(Stop::Timeout, error.to_string())),
            Err(error @ Error::TooMuch("memory")) => Ok(stopped(Stop::Memory, error.to_string())),
            Err(error @ Error::TooMuch(_)) => Ok(stopped(Stop::Disk, error.to_string())),
            Err(error @ (Error::NotInstalled | Error::NoBox(_))) => Err(unavailable(&error)),
            Err(Error::Io(error)) => Err(RunError::internal(error)),
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod elsewhere {
    use crate::{
        RunError,
        sandbox::{Finished, Spawn},
    };

    pub(crate) fn check() -> Result<(), RunError> {
        Err(RunError::unavailable(
            "File converters can't run here: CALC_CODE_SANDBOX=landlock is for Linux only.",
            "Use `auto`.",
        ))
    }

    pub(crate) fn run(spawn: &Spawn<'_>) -> Result<Finished, RunError> {
        let _ = spawn.folder;
        check().and_then(|()| Err(RunError::internal("there is no box here")))
    }
}
