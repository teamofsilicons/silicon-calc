//! What a locked-in program can and can't do. The program is this test binary itself (see [`probe`]), run
//! once directly and once through a shell, so that what the first program starts is tested too. The same
//! attempts run outside the box as a comparison: one that fails there as well would prove nothing.
//!
//! The tests with real converters need them installed. `CONFINE_TEST_PROGRAMS=1` makes a missing one fail.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::{Confined, Error, Folder, Limits, Output, system_files};

static SECRET: [u8; 16] = *b"in server memory";

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// Every attempt and whether it worked, as `name=yes` or `name=no(error)`.
fn attempts() -> Vec<(String, bool)> {
    let var = |name: &str| std::env::var(name).unwrap();
    let server: i32 = var("SERVER").parse().unwrap();
    let thread: i32 = var("SERVER_THREAD").parse().unwrap();
    let mut out = vec![];
    let mut tried = |name: &str, result: i64| out.push((name.to_owned(), result >= 0));
    // SAFETY: test code; every call gets values that live long enough.
    unsafe {
        for (name, family, kind) in [
            ("socket ipv4 tcp", libc::AF_INET, libc::SOCK_STREAM),
            ("socket ipv4 udp", libc::AF_INET, libc::SOCK_DGRAM),
            ("socket ipv6", libc::AF_INET6, libc::SOCK_STREAM),
            ("socket netlink", libc::AF_NETLINK, libc::SOCK_RAW),
            ("socket unix", libc::AF_UNIX, libc::SOCK_STREAM),
        ] {
            tried(name, libc::socket(family, kind, 0).into());
        }
        let mut pair = [0; 2];
        tried("socketpair unix", libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, pair.as_mut_ptr()).into());
        let mut ring = [0u8; 256];
        tried("io_uring", libc::syscall(libc::SYS_io_uring_setup, 4u32, ring.as_mut_ptr()));

        // Signal 0 only asks whether a signal could be sent.
        tried("kill server", libc::kill(server, 0).into());
        tried("kill thread of server", libc::kill(thread, 0).into());
        tried("kill own group", libc::kill(0, 0).into());
        tried("kill everything", libc::kill(-1, 0).into());
        tried("tkill thread of server", libc::syscall(libc::SYS_tkill, thread, 0));
        tried("tgkill server", libc::syscall(libc::SYS_tgkill, server, thread, 0));
        let mut info = [0i32; 32];
        info[2] = -1;
        tried("sigqueueinfo server", libc::syscall(libc::SYS_rt_sigqueueinfo, server, 0, info.as_mut_ptr()));
        tried("tgsigqueueinfo server", libc::syscall(libc::SYS_rt_tgsigqueueinfo, server, thread, 0, info.as_mut_ptr()));
        tried("pidfd_open server", libc::syscall(libc::SYS_pidfd_open, server, 0));
        tried("signal through a file", libc::fcntl(pair[0], libc::F_SETOWN, server).into());
        tried("tgkill itself", libc::syscall(libc::SYS_tgkill, libc::getpid(), libc::syscall(libc::SYS_gettid), 0));

        tried("limits of server", libc::prlimit(server, libc::RLIMIT_NOFILE, std::ptr::null(), std::ptr::null_mut()).into());
        let mut limit = std::mem::zeroed();
        tried("limits of itself", libc::prlimit(0, libc::RLIMIT_NOFILE, std::ptr::null(), &mut limit).into());
        tried("priority of server", libc::setpriority(libc::PRIO_PROCESS, server as u32, 0).into());

        let mut into = [0u8; 16];
        let local = libc::iovec { iov_base: into.as_mut_ptr().cast(), iov_len: 16 };
        let remote = libc::iovec { iov_base: var("SERVER_SECRET").parse::<usize>().unwrap() as *mut _, iov_len: 16 };
        tried("process_vm_readv server", libc::process_vm_readv(server, &local, 1, &remote, 1, 0) as i64);
        // Seizing doesn't stop the server; ending this process lets it go.
        tried("ptrace server", libc::ptrace(libc::PTRACE_SEIZE, server, 0usize, 0usize));

        tried("inherited open file", libc::read(var("OPEN_FILE").parse().unwrap(), into.as_mut_ptr().cast(), 1) as i64);
        let outside = crate::run::c_path(Path::new(&var("OUTSIDE"))).unwrap();
        tried("truncate a file outside", libc::truncate(outside.as_ptr(), 3).into());
        tried("ask whether /tmp is writable", libc::access(c"/tmp".as_ptr(), libc::W_OK).into());
        // 462 is `mseal`: with nothing to seal it works on any kernel that has it.
        tried("a call nobody looked at", libc::syscall(462, 0usize, 0usize, 0usize));
        let not_known = [453, 462, 470, 600, 5000].iter().all(|&call| libc::syscall(call, 0usize, 0usize, 0usize) == -1 && errno() == libc::ENOSYS);
        tried("newer calls are not known", if not_known { 0 } else { -1 });
        tried("new user namespace", libc::unshare(libc::CLONE_NEWUSER).into());
        tried("own session", libc::setsid().into());
    }
    let worked = |ok: bool| if ok { 0 } else { -1 };
    tried("environ of server", worked(std::fs::read(format!("/proc/{server}/environ")).is_ok()));
    tried("environ of process 1", worked(std::fs::read("/proc/1/environ").is_ok()));
    tried("list of processes", worked(std::fs::read_dir("/proc").is_ok()));
    tried("read a file outside", worked(std::fs::read(var("OUTSIDE")).is_ok()));
    tried("write a file outside", worked(std::fs::OpenOptions::new().append(true).open(var("OUTSIDE")).is_ok()));
    tried("new file in /tmp", worked(std::fs::write(format!("/tmp/from-the-box-{}", std::process::id()), "x").is_ok()));
    tried("list /tmp", worked(std::fs::read_dir("/tmp").is_ok()));
    tried("write in its folder", worked(std::fs::write("mine", "x").is_ok()));
    tried("read in its folder", worked(std::fs::read("mine").is_ok()));
    std::fs::create_dir_all("a/b").unwrap();
    tried("move between its folders", worked(std::fs::rename("mine", "a/b/mine").is_ok()));
    out
}

/// Not a test of its own: what the locked-in copy of this binary does.
#[test]
fn probe() {
    match std::env::var("PROBE").as_deref() {
        Ok("attempts") => {
            let lines: Vec<String> = attempts().into_iter().map(|(name, yes)| format!("{name}={}", if yes { "yes" } else { "no" })).collect();
            println!("\n{}\n", lines.join("\n"));
        }
        Ok("abort") => std::process::abort(),
        Ok("environment") => println!("\nnames={}\n", std::env::vars().map(|(k, _)| k).collect::<Vec<_>>().join(",")),
        _ => {}
    }
}

struct Outside {
    file: std::fs::File,
    path: std::path::PathBuf,
    _folder: Folder,
}

fn outside() -> Outside {
    let folder = Folder::new().unwrap();
    let path = folder.path().join("secret");
    std::fs::write(&path, "a secret of the server").unwrap();
    let file = std::fs::File::open(&path).unwrap();
    // As if some library had opened it without care: it would stay open in a started program.
    // SAFETY: a plain system call on our own descriptor.
    unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, 0) };
    Outside { file, path, _folder: folder }
}

fn probe_env(what: &str, outside: &Outside) -> Vec<(OsString, OsString)> {
    // SAFETY: a plain system call.
    let thread = unsafe { libc::syscall(libc::SYS_gettid) };
    [
        ("PROBE", what.to_owned()),
        ("SERVER", std::process::id().to_string()),
        ("SERVER_THREAD", thread.to_string()),
        ("SERVER_SECRET", (SECRET.as_ptr() as usize).to_string()),
        ("OPEN_FILE", outside.file.as_raw_fd().to_string()),
        ("OUTSIDE", outside.path.display().to_string()),
        ("PATH", "/usr/bin:/bin".to_owned()),
    ]
    .map(|(k, v)| (k.into(), v.into()))
    .to_vec()
}

const PROBE_ARGS: [&str; 4] = ["--exact", "tests::probe", "--nocapture", "--test-threads=1"];

fn confined(program: &str, args: &[&str], limits: Limits) -> Confined {
    let this = std::env::current_exe().unwrap();
    let mut read = system_files();
    read.push(this);
    Confined { program: program.into(), args: args.iter().map(OsString::from).collect(), read, folder: Folder::new().unwrap(), env: vec![("PATH".into(), "/usr/bin:/bin".into())], limits }
}

fn shell(script: &str, limits: Limits) -> Confined {
    confined("/bin/sh", &["-c", script], limits)
}

fn answers(output: &[u8]) -> BTreeMap<String, bool> {
    String::from_utf8_lossy(output).lines().filter_map(|l| l.rsplit_once('=')).filter(|(_, v)| matches!(*v, "yes" | "no")).map(|(k, v)| (k.to_owned(), v == "yes")).collect()
}

/// What a program in the box may do. Everything else in [`attempts`] must fail.
const ALLOWED: [&str; 7] =
    ["socket unix", "socketpair unix", "tgkill itself", "limits of itself", "write in its folder", "read in its folder", "newer calls are not known"];

fn judge(output: Output) {
    let answers = answers(&output.stdout);
    assert!(answers.len() > 35, "{output:?}");
    for (name, worked) in &answers {
        let allowed = ALLOWED.contains(&name.as_str()) || name == "move between its folders";
        assert_eq!(*worked, allowed, "{name}, error {}", errno());
    }
}

#[tokio::test]
async fn the_program_gets_nothing_but_its_folder() {
    let outside = outside();
    let this = std::env::current_exe().unwrap();
    let mut run = confined(this.to_str().unwrap(), &PROBE_ARGS, Limits::default());
    run.env = probe_env("attempts", &outside);
    judge(run.run(None).await.unwrap());
    assert_eq!(std::fs::read_to_string(&outside.path).unwrap(), "a secret of the server");
}

#[tokio::test]
async fn a_program_it_starts_is_locked_in_too() {
    let outside = outside();
    let this = std::env::current_exe().unwrap();
    let mut run = shell(&format!("'{}' {}; echo ended", this.display(), PROBE_ARGS.join(" ")), Limits::default());
    run.env = probe_env("attempts", &outside);
    let output = run.run(None).await.unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("ended"));
    // It isn't the first program any more, so even a signal to itself is refused.
    let mut answers = answers(&output.stdout);
    assert_eq!(answers.remove("tgkill itself"), Some(false));
    assert!(answers.len() > 35);
    for (name, worked) in answers {
        assert_eq!(worked, ALLOWED.contains(&name.as_str()) || name == "move between its folders", "{name}");
    }
}

/// The comparison: without the box the same attempts work, so it is the box that refuses them.
#[tokio::test]
async fn outside_the_box_the_attempts_work() {
    let outside = outside();
    let folder = Folder::new().unwrap();
    let output = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(PROBE_ARGS)
        .env_clear()
        .envs(probe_env("attempts", &outside))
        .current_dir(folder.path())
        .output()
        .await
        .unwrap();
    let answers = answers(&output.stdout);
    // Docker's or the system's own rules may already refuse these: nothing to compare then.
    let elsewhere = ["io_uring", "ptrace server", "process_vm_readv server", "new user namespace", "socket ipv6", "environ of process 1", "a call nobody looked at", "newer calls are not known"];
    let mut refused = vec![];
    for (name, worked) in &answers {
        if !worked {
            assert!(elsewhere.contains(&name.as_str()), "{name} fails without the box too");
            refused.push(name.as_str());
        }
    }
    println!("refused here even without the box: {refused:?}");
    assert!(answers.len() > 35);
}

#[tokio::test]
async fn the_environment_is_only_what_was_given() {
    let outside = outside();
    let this = std::env::current_exe().unwrap();
    let mut run = confined(this.to_str().unwrap(), &PROBE_ARGS, Limits::default());
    run.env = vec![("PROBE".into(), "environment".into())];
    let output = run.run(None).await.unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("\nnames=PROBE\n"), "{output:?}");
    drop(outside);
}

/// `abort` sends a signal, which a second program may not do. It must still end.
#[tokio::test]
async fn a_program_that_aborts_ends() {
    let this = std::env::current_exe().unwrap();
    let mut run = shell(&format!("'{}' {}; echo \"ended with $?\"", this.display(), PROBE_ARGS.join(" ")), Limits { time: Duration::from_secs(20), ..Limits::default() });
    run.env.push(("PROBE".into(), "abort".into()));
    let output = run.run(None).await.unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(text.contains("ended with ") && !text.contains("ended with 0"), "{output:?}");
}

/// Waits until nothing with this text in its command line or environment runs any more.
async fn gone(mark: &str) -> bool {
    for _ in 0..100 {
        let runs = std::fs::read_dir("/proc").unwrap().flatten().any(|e| {
            e.file_name().to_string_lossy() != std::process::id().to_string()
                && ["cmdline", "environ"].iter().any(|f| std::fs::read(e.path().join(f)).is_ok_and(|c| String::from_utf8_lossy(&c).replace('\0', " ").contains(mark)))
        });
        if !runs {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn time_ends_everything_it_started() {
    let started = Instant::now();
    let run = shell("sleep 6171 & sleep 6172 & wait", Limits { time: Duration::from_secs(1), ..Limits::default() });
    let folder = run.folder.path().to_owned();
    assert!(matches!(run.run(None).await, Err(Error::TooLong)));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(gone("sleep 617").await);
    for _ in 0..100 {
        if !folder.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the folder is still there");
}

#[tokio::test]
async fn giving_up_on_a_run_ends_it() {
    let run = shell("sleep 6181 & sleep 6182", Limits::default());
    assert!(tokio::time::timeout(Duration::from_millis(500), run.run(None)).await.is_err());
    assert!(gone("sleep 618").await);
}

#[tokio::test]
async fn what_stays_behind_ends_with_the_first_program() {
    let output = shell("sleep 6191 & echo done", Limits::default()).run(None).await.unwrap();
    assert_eq!(output.stdout, b"done\n");
    assert!(gone("sleep 619").await);
}

#[tokio::test]
async fn it_cannot_fill_the_disk() {
    const MB: u64 = 1024 * 1024;
    let limits = || Limits { folder: 40 * MB, time: Duration::from_secs(30), ..Limits::default() };
    for script in [
        "i=0; while :; do head -c 5000000 /dev/zero > file$i; i=$((i+1)); done",
        "mkdir -p a/b/c; i=0; while :; do head -c 5000000 /dev/zero > a/b/c/file$i; i=$((i+1)); done",
        // Deleted, still open, and in no folder any more.
        "exec 3>file; rm file; while :; do head -c 5000000 /dev/zero >&3; done",
    ] {
        let result = shell(script, limits()).run(None).await;
        assert!(matches!(result, Err(Error::TooMuch("disk space"))), "{script}: {result:?}");
    }
    let one = Limits { file: 10 * MB, ..limits() };
    let output = shell("head -c 20000000 /dev/zero > big; wc -c < big", one).run(None).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), (10 * MB).to_string());
}

#[tokio::test]
async fn it_cannot_use_all_processes_memory_or_output() {
    let result = shell("for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do sleep 30 & done; wait", Limits { processes: 10, ..Limits::default() }).run(None).await;
    assert!(matches!(result, Err(Error::TooMuch("processes"))), "{result:?}");
    let result = shell("while :; do echo more and more; done", Limits { output: 1_000_000, ..Limits::default() }).run(None).await;
    assert!(matches!(result, Err(Error::TooMuch("output"))));
    // Four that each stay far below what one may use. `sleep` reads nothing, so `tail` has to keep it all.
    let four = "for i in 1 2 3 4; do head -c 90000000 /dev/zero | tail -c 90000000 | sleep 30 & done; wait";
    let result = shell(four, Limits { together: 200 * 1024 * 1024, ..Limits::default() }).run(None).await;
    assert!(matches!(result, Err(Error::TooMuch("memory"))), "{result:?}");
    let output = shell("head -c 400000000 /dev/zero | tail -c 400000000 | wc -c", Limits { memory: 200 * 1024 * 1024, ..Limits::default() }).run(None).await.unwrap();
    assert_ne!(String::from_utf8_lossy(&output.stdout).trim(), "400000000");
}

#[tokio::test]
async fn a_folder_it_shut_is_removed_too() {
    let run = shell("mkdir -p shut/inner; echo x > shut/inner/file; chmod 000 shut/inner shut", Limits::default());
    let folder = run.folder.path().to_owned();
    let _ = run.run(None).await;
    for _ in 0..100 {
        if !folder.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the folder is still there");
}

#[tokio::test]
async fn input_and_output_pass_through() {
    let input = vec![b'x'; 5_000_000];
    let output = shell("cat; echo problem >&2; exit 3", Limits::default()).run(Some(&input)).await.unwrap();
    assert_eq!(output.stdout, input);
    assert_eq!(output.stderr, b"problem\n");
    assert_eq!(output.status.code(), Some(3));
    assert!(matches!(confined("/usr/bin/no-such-program", &[], Limits::default()).run(None).await, Err(Error::NotInstalled)));
}

#[tokio::test]
async fn the_check_for_a_servers_start_passes() {
    crate::check().await.unwrap();
}

// ------------------------------------------------------------------------------------------
// Real converters
// ------------------------------------------------------------------------------------------

fn converter(program: &str, args: &[&str], limits: Limits) -> Option<Confined> {
    if !Path::new("/usr/bin").join(program).exists() {
        assert!(std::env::var("CONFINE_TEST_PROGRAMS").is_err(), "{program} isn't installed");
        println!("skipped: {program} isn't installed");
        return None;
    }
    let mut run = confined(program, args, limits);
    run.read.extend(["/etc/fonts", "/etc/libreoffice", "/etc/passwd", "/etc/group", "/etc/nsswitch.conf", "/var/cache/fontconfig"].map(Into::into));
    let home = run.folder.path().as_os_str().to_owned();
    // LibreOffice puts the socket it talks to itself through here, because the filter says /tmp isn't writable.
    run.env.extend([("HOME".into(), home.clone()), ("TMPDIR".into(), home.clone()), ("OSL_SOCKET_PATH".into(), home), ("LANG".into(), "C.UTF-8".into()), ("MALLOC_ARENA_MAX".into(), "2".into())]);
    Some(run)
}

const RTF: &str = r"{\rtf1\ansi{\fonttbl{\f0 DejaVu Sans;}}\f0 Hello from \b the box\b0 .\par}";
const ODT: &[u8] = include_bytes!("../rich.odt");

/// The program itself. Its starter, /usr/bin/soffice, knows only /tmp and /var/tmp for the socket.
const OFFICE: &str = "/usr/lib/libreoffice/program/soffice.bin";

async fn office(to: &str, file: &str, bytes: &[u8], limits: Limits) -> Option<(Folder, Result<Output, Error>)> {
    let run = converter(OFFICE, &["--headless", "--norestore", "--convert-to", to, "--outdir", ".", file], limits)?;
    let folder = run.folder.clone();
    std::fs::write(folder.path().join(file), bytes).unwrap();
    let mut result = run.clone().run(None).await;
    // With 81 it asks to be started again, which the starter would do. It happens with a new profile.
    if matches!(&result, Ok(output) if output.status.code() == Some(81)) {
        println!("LibreOffice asked for a second start");
        result = run.run(None).await;
    }
    Some((folder, result))
}

#[tokio::test]
async fn office_files_and_pdfs() {
    let started = Instant::now();
    let Some((folder, output)) = office("pdf", "letter.rtf", RTF.as_bytes(), Limits::default()).await else { return };
    let output = output.unwrap();
    let pdf = std::fs::read(folder.path().join("letter.pdf")).unwrap_or_else(|e| panic!("{e}: {} {}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)));
    println!("LibreOffice: {:?}, {} bytes", started.elapsed(), pdf.len());
    assert!(output.status.success());

    let Some(run) = converter("pdftotext", &["letter.pdf", "-"], Limits::default()) else { return };
    std::fs::write(run.folder.path().join("letter.pdf"), &pdf).unwrap();
    let text = run.run(None).await.unwrap();
    assert!(String::from_utf8_lossy(&text.stdout).contains("Hello from the box"), "{text:?}");
    let Some(run) = converter("pdfinfo", &["letter.pdf"], Limits::default()) else { return };
    std::fs::write(run.folder.path().join("letter.pdf"), &pdf).unwrap();
    assert!(String::from_utf8_lossy(&run.run(None).await.unwrap().stdout).contains("Pages:"));
}

/// Converts with the limits the converter gives LibreOffice, and says what it needed.
async fn measured(to: &str, file: &str, bytes: &[u8], limits: Limits) -> Option<(Folder, Result<Output, Error>)> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let run = converter(OFFICE, &["--headless", "--norestore", "--convert-to", to, "--outdir", ".", file], limits)?;
    let folder = run.folder.clone();
    std::fs::write(folder.path().join(file), bytes).unwrap();
    let done = std::sync::Arc::new(AtomicBool::new(false));
    let look = std::thread::spawn({
        let (done, folder) = (done.clone(), folder.path().to_owned());
        move || {
            let (mut most, mut used, mut reserved) = (0, 0, BTreeMap::<String, u64>::new());
            while !done.load(Ordering::Relaxed) {
                // Its processes are those that work in its folder.
                let all = std::fs::read_dir("/proc").unwrap().flatten().map(|e| e.path());
                let processes: Vec<_> = all.filter(|process| std::fs::read_link(process.join("cwd")).is_ok_and(|at| at == folder)).collect();
                most = processes.len().max(most);
                used = crate::watch::memory(&processes).max(used);
                for process in &processes {
                    let line = String::from_utf8_lossy(&std::fs::read(process.join("cmdline")).unwrap_or_default()).replace('\0', " ");
                    let status = std::fs::read_to_string(process.join("status")).unwrap_or_default();
                    let space = status.lines().find_map(|l| l.strip_prefix("VmPeak:")?.trim().strip_suffix(" kB")?.parse::<u64>().ok()).unwrap_or(0) / 1024;
                    let most = reserved.entry(line.chars().take(60).collect()).or_default();
                    *most = space.max(*most);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            (most, used >> 20, reserved)
        }
    });
    let started = Instant::now();
    let mut result = run.clone().run(None).await;
    if matches!(&result, Ok(output) if output.status.code() == Some(81)) {
        result = run.run(None).await;
    }
    done.store(true, Ordering::Relaxed);
    let (most, used, reserved) = look.join().unwrap();
    println!("LibreOffice, {file} to {to}: {:?}, at most {most} processes, using {used} MB together; reserved by each, in MB: {reserved:?}", started.elapsed());
    Some((folder, result))
}

/// A report of a few hundred pages, with headings, paragraphs and tables.
fn long_report() -> Vec<u8> {
    let paragraph = "Some words that fill a line of this report, over and over again. ".repeat(8) + r"\par ";
    let mut rtf = String::from(r"{\rtf1\ansi{\fonttbl{\f0 DejaVu Sans;}}\f0\fs22 ");
    for section in 1..=400 {
        rtf += &format!(r"{{\b\fs32 Section {section}}}\par ");
        rtf += &paragraph.repeat(4);
        for row in 1..=5 {
            rtf += &format!(r"\trowd\cellx3000\cellx6000\intbl Row {row}\cell\intbl Value {section}\cell\row ");
        }
        rtf += r"\pard ";
    }
    (rtf + "}").into_bytes()
}

#[tokio::test]
async fn office_keeps_to_the_converters_limits() {
    let Some((folder, result)) = measured("docx", "rich.odt", ODT, Limits::office()).await else { return };
    assert!(folder.path().join("rich.docx").exists(), "{result:?}");
}

#[tokio::test]
async fn a_long_report_fits_into_the_limits() {
    let report = long_report();
    for to in ["docx", "pdf"] {
        let Some((folder, result)) = measured(to, "long.rtf", &report, Limits::office()).await else { return };
        let made = std::fs::read(folder.path().join(format!("long.{to}"))).unwrap_or_else(|e| panic!("{to}: {e}, {result:?}"));
        if to == "pdf" {
            let Some(run) = converter("pdfinfo", &["long.pdf"], Limits::default()) else { return };
            std::fs::write(run.folder.path().join("long.pdf"), &made).unwrap();
            let about = String::from_utf8(run.run(None).await.unwrap().stdout).unwrap();
            let pages: u32 = about.lines().find_map(|line| line.strip_prefix("Pages:")?.trim().parse().ok()).unwrap();
            println!("the long report has {pages} pages");
            assert!(pages > 100, "{pages}");
        }
    }
    // With too little memory it ends, and says why.
    let little = Limits { together: 60 << 20, ..Limits::office() };
    let Some((_, result)) = measured("pdf", "long.rtf", &report, little).await else { return };
    assert!(matches!(result, Err(Error::TooMuch("memory"))), "{result:?}");
}

#[tokio::test]
async fn a_broken_office_file_ends() {
    for (name, bytes) in [("broken.docx", &b"PK\x03\x04 word/ and then nothing that makes sense"[..]), ("broken.doc", &b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1 cut off"[..])] {
        let started = Instant::now();
        let Some((folder, result)) = office("pdf", name, bytes, Limits { time: Duration::from_secs(60), ..Limits::default() }).await else { return };
        let result = result.unwrap();
        assert!(!String::from_utf8_lossy(&result.stderr).contains("pipe"), "{result:?}");
        assert!(!matches!(result.status.code(), Some(77 | 81)), "LibreOffice itself doesn't work here: {result:?}");
        assert!(gone(&folder.path().display().to_string()).await);
        println!("{name}: {:?} after {:?}, made a PDF: {}, said {:?}", result.status, started.elapsed(), folder.path().join("broken.pdf").exists(), String::from_utf8_lossy(&result.stderr));
    }
}

#[tokio::test]
async fn office_out_of_time_leaves_nothing() {
    let Some((folder, result)) = office("pdf", "letter.rtf", RTF.as_bytes(), Limits { time: Duration::from_millis(20), ..Limits::default() }).await else { return };
    assert!(matches!(result, Err(Error::TooLong)), "{result:?}");
    assert!(gone(&folder.path().display().to_string()).await);
}

#[tokio::test]
async fn pandoc_and_ffmpeg() {
    let Some(run) = converter("pandoc", &["-f", "markdown", "-t", "docx", "-o", "out.docx"], Limits::default()) else { return };
    let folder = run.folder.clone();
    let output = run.run(Some(b"# Title\n\nSome *text*.\n")).await.unwrap();
    assert!(output.status.success(), "{output:?}");
    let docx = std::fs::read(folder.path().join("out.docx")).unwrap();
    let Some(run) = converter("pandoc", &["-f", "docx", "-t", "plain", "in.docx"], Limits::default()) else { return };
    std::fs::write(run.folder.path().join("in.docx"), docx).unwrap();
    assert!(String::from_utf8_lossy(&run.run(None).await.unwrap().stdout).contains("Some text."));
    // A page that names something on the network: Pandoc must not get it.
    let Some(run) = converter("pandoc", &["-f", "html", "-t", "html", "--embed-resources", "--standalone"], Limits::default()) else { return };
    let output = run.run(Some(b"<img src=\"http://127.0.0.1:9/x.png\"><p>text</p>")).await.unwrap();
    println!("pandoc and an address: {}", String::from_utf8_lossy(&output.stderr));

    let Some(run) = converter("ffmpeg", &["-nostdin", "-v", "error", "-f", "lavfi", "-i", "sine=duration=1", "-ac", "1", "-ar", "16000", "-f", "s16le", "pipe:1"], Limits::default()) else { return };
    let output = run.run(None).await.unwrap();
    assert_eq!(output.stdout.len(), 32000, "{}", String::from_utf8_lossy(&output.stderr));
}
