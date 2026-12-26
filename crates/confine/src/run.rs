//! Starts a program in the box, waits for it, and ends everything it started.

use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

use crate::folder::Folder;
use crate::{filter, landlock, watch};

pub use crate::landlock::{LOWEST_VERSION, version as landlock_version};

#[derive(Debug, Clone)]
pub struct Limits {
    pub time: Duration,
    /// Address space of each process, in bytes. Programs reserve far more of it than they use.
    pub memory: u64,
    /// Memory all processes really use together, in bytes.
    pub together: u64,
    /// The largest single file, in bytes.
    pub file: u64,
    /// Everything in the folder together, files that were deleted while still open included.
    pub folder: u64,
    /// The program is stopped when the disk the folder is on has less than this left, so that others
    /// can go on.
    pub keep_free: u64,
    pub processes: usize,
    /// The most it may print.
    pub output: usize,
}

impl Default for Limits {
    fn default() -> Self {
        const MB: u64 = 1024 * 1024;
        Limits {
            time: Duration::from_secs(120),
            memory: 2048 * MB,
            together: 2048 * MB,
            file: 512 * MB,
            folder: 512 * MB,
            keep_free: 64 * MB,
            processes: 64,
            output: 512 * MB as usize,
        }
    }
}

impl Limits {
    /// For LibreOffice. It reserves 400 MB for a single page already, and starts helpers (gpg, a shell that asks
    /// for printers) that live for a moment. So neither what one process reserves nor their number says much;
    /// what all of them really use does.
    pub fn office() -> Self {
        Limits { memory: 4 << 30, processes: 32, ..Limits::default() }
    }
}

/// One run of a program.
#[derive(Clone)]
pub struct Confined {
    pub program: OsString,
    pub args: Vec<OsString>,
    /// Files and folders it may read and run. Ones that don't exist are skipped.
    pub read: Vec<PathBuf>,
    /// The only folder it may write. It starts there.
    pub folder: Folder,
    /// Its whole environment.
    pub env: Vec<(OsString, OsString)>,
    pub limits: Limits,
}

#[derive(Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug)]
pub enum Error {
    /// The program isn't there.
    NotInstalled,
    /// The box can't be set up here, so nothing was run.
    NoBox(std::io::Error),
    TooLong,
    /// It used, wrote, printed or started more than it may.
    TooMuch(&'static str),
    Io(std::io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotInstalled => write!(f, "the program isn't installed"),
            Error::NoBox(e) => write!(f, "the program can't be locked in here: {e}"),
            Error::TooLong => write!(f, "the program took too long"),
            Error::TooMuch(what) => write!(f, "the program used too much: {what}"),
            Error::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl Confined {
    /// Runs the program to its end, with `input` as what it reads. Dropping the future stops it.
    pub async fn run(self, input: Option<&[u8]>) -> Result<Output, Error> {
        let mut entry = Entry::prepare(&self).map_err(Error::NoBox)?;
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .current_dir(self.folder.path())
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // A group of its own, so that everything it starts can be ended together. The filter
            // doesn't let anything leave the group.
            .process_group(0);
        // SAFETY: `lock_in` only makes system calls and allocates nothing, as needed after a fork.
        unsafe { command.pre_exec(move || entry.lock_in()) };
        let child = command.spawn().map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { Error::NotInstalled } else { Error::NoBox(e) })?;
        drop(command);
        let group = child.id().map(|id| id as i32).ok_or_else(|| Error::Io(std::io::Error::other("the program has no number")))?;
        let ended = Arc::new(AtomicBool::new(false));
        let mut running = Running { child: Some(child), group, folder: Some(self.folder.clone()), ended: ended.clone() };
        let child = running.child.as_mut().unwrap();
        let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take().unwrap(), child.stderr.take().unwrap());

        let feed = async move {
            if let (Some(mut pipe), Some(input)) = (stdin, input) {
                // A program that stops reading early isn't an error by itself.
                let _ = pipe.write_all(input).await;
            }
            Ok(())
        };
        let end = async {
            let status = child.wait().await.map_err(Error::Io)?;
            // Nothing it started outlives it, or its output would never end.
            kill_group(group);
            ended.store(collect(group).await, Ordering::Relaxed);
            Ok(status)
        };
        let work = async { tokio::try_join!(feed, read(stdout, self.limits.output), read(stderr, 1024 * 1024), end) };
        let ((), stdout, stderr, status) = tokio::select! {
            result = work => result?,
            () = tokio::time::sleep(self.limits.time) => return Err(Error::TooLong),
            what = watch::watch(self.folder.path().to_owned(), group, self.limits.clone()) => return Err(Error::TooMuch(what)),
        };
        Ok(Output { status, stdout, stderr })
    }
}

async fn read(mut from: impl AsyncRead + Unpin, most: usize) -> Result<Vec<u8>, Error> {
    let mut out = vec![];
    (&mut from).take(most as u64 + 1).read_to_end(&mut out).await.map_err(Error::Io)?;
    if out.len() > most { Err(Error::TooMuch("output")) } else { Ok(out) }
}

fn kill_group(group: i32) {
    // SAFETY: a plain system call. The number stays taken as long as anything in the group lives.
    unsafe { libc::kill(-group, libc::SIGKILL) };
}

/// Waits until nothing of a killed group is left. In a pod the server is process 1, so what the program
/// left behind is ours to collect. Asking for this group only never takes another child's result away.
/// Says whether the group is gone.
async fn collect(group: i32) -> bool {
    for _ in 0..1000 {
        // SAFETY: plain system calls; the first accepts that nobody wants the status.
        unsafe {
            while libc::waitpid(-group, std::ptr::null_mut(), libc::WNOHANG) > 0 {}
            if libc::kill(-group, 0) < 0 {
                return true;
            }
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    false
}

/// Ends the whole group when a run is over, whatever way it ended, and only then lets the folder go.
struct Running {
    child: Option<Child>,
    group: i32,
    folder: Option<Folder>,
    /// The group is gone. Its number may belong to somebody else already, so it gets no signal any more.
    ended: Arc<AtomicBool>,
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.ended.load(Ordering::Relaxed) {
            return;
        }
        kill_group(self.group);
        let (child, folder, group) = (self.child.take(), self.folder.take(), self.group);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        runtime.spawn(async move {
            if let Some(mut child) = child {
                let _ = child.wait().await;
            }
            collect(group).await;
            drop(folder);
        });
    }
}

/// Everything the new process needs to lock itself in, made before the fork.
struct Entry {
    rules: landlock::Rules,
    filter: filter::Filter,
    limits: [(libc::__rlimit_resource_t, u64); 5],
}

impl Entry {
    fn prepare(run: &Confined) -> std::io::Result<Entry> {
        Ok(Entry {
            rules: landlock::Rules::new(&run.read, run.folder.path())?,
            filter: filter::Filter::new(),
            limits: [
                (libc::RLIMIT_AS, run.limits.memory),
                (libc::RLIMIT_FSIZE, run.limits.file),
                (libc::RLIMIT_CPU, run.limits.time.as_secs().max(1)),
                (libc::RLIMIT_CORE, 0),
                (libc::RLIMIT_NOFILE, 1024),
            ],
        })
    }

    /// Runs in the new process, after the fork: system calls only.
    fn lock_in(&mut self) -> std::io::Result<()> {
        // SAFETY: plain system calls on values this process owns.
        unsafe {
            // Every open file but its own input and output closes when the program starts. (Not at once:
            // std still tells the server through one of them if the start fails.)
            ok(libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, libc::CLOSE_RANGE_CLOEXEC))?;
            // If memory runs out, this process goes first and the server stays. Good to have, not a lock.
            let file = libc::open(c"/proc/self/oom_score_adj".as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
            if file >= 0 {
                libc::write(file, b"1000".as_ptr().cast(), 4);
                libc::close(file);
            }
            for (what, most) in self.limits {
                ok(libc::setrlimit(what, &libc::rlimit { rlim_cur: most, rlim_max: most }) as libc::c_long)?;
            }
            // Programs with special rights (setuid) don't get them any more. Both locks need this.
            ok(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) as libc::c_long)?;
        }
        self.rules.enter()?;
        self.filter.enter()
    }
}

pub(crate) fn ok(result: libc::c_long) -> std::io::Result<()> {
    if result < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
}

/// What nearly every program needs to start at all.
pub fn system_files() -> Vec<PathBuf> {
    ["/usr", "/bin", "/lib", "/lib64", "/etc/ld.so.cache"].map(PathBuf::from).to_vec()
}

/// Tries the box once, for a server's start: a shell must be able to work in its folder and must not be
/// able to read a file next to it.
pub async fn check() -> Result<(), Error> {
    let folder = Folder::new().map_err(Error::Io)?;
    let other = Folder::new().map_err(Error::Io)?;
    let secret = other.path().join("secret");
    std::fs::write(&secret, "secret").map_err(Error::Io)?;
    let script = r#"echo inside > file && cat file; read -r found < "$0" && echo "$found"; exit 0"#;
    let output = Confined {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into(), secret.as_os_str().to_owned()],
        read: system_files(),
        folder,
        env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        limits: Limits { time: Duration::from_secs(20), ..Limits::default() },
    }
    .run(None)
    .await?;
    if output.stdout == b"inside\n" {
        return Ok(());
    }
    let saw_it = output.stdout.windows(6).any(|w| w == b"secret");
    Err(Error::NoBox(std::io::Error::other(if saw_it { "it could read a file it must not see" } else { "a program can't work inside it" })))
}

pub(crate) fn c_path(path: &std::path::Path) -> std::io::Result<std::ffi::CString> {
    std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(std::io::Error::other)
}
