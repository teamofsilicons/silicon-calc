//! Measures what LibreOffice needs for a large sheet, and whether it gets it. For Linux.
//! `make DIR ROWS COLS` writes the sheet as XLS and ODS, with generous limits. `run DIR ROWS COLS FORMAT in|out` opens one of
//! those files or makes one, with Calc's own limits, and prints one line. It ends with 1 when the conversion was refused.
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use calc_engine::{
    Workbook,
    formats::{self, ExportOptions, Format, ImportOptions},
    ops::{Actor, CellWrite},
};
use calc_runner::{Runner, RunnerConfig, SandboxMode};

/// Ten kinds of columns, over and over: numbers, dates, short and unique text, and one formula per row.
fn workbook(rows: u32, cols: u32) -> Workbook {
    let mut csv = (0..cols)
        .map(|c| format!("column {c}"))
        .collect::<Vec<_>>()
        .join(",");
    for r in 1..rows {
        csv.push('\n');
        for c in 0..cols {
            if c > 0 {
                csv.push(',');
            }
            csv += &match c % 10 {
                0 => format!("{r}"),
                1 => format!("Customer {r} of list {c}"),
                2 => ["Delhi", "Mumbai", "Pune", "Chennai"][(r % 4) as usize].into(),
                3 => format!("{}.{:02}", r * 7 % 9973, r % 100),
                4 => format!("2026-{:02}-{:02}", r % 12 + 1, r % 28 + 1),
                5 => format!("{}", r % 500),
                6 => format!("order-{:06}-{c}", r * 31 % 999_983),
                7 => format!("0.{:04}", r * 13 % 9999),
                8 => ["open", "paid", "late"][(r % 3) as usize].into(),
                _ => String::new(),
            };
        }
    }
    let actor = Actor {
        account: "test",
        at: 1,
    };
    let imported = formats::import(Format::Csv, csv.as_bytes(), &ImportOptions::default()).unwrap();
    let mut wb = Workbook::empty();
    let op = imported.plan(&wb, None).op;
    wb.apply(&op, &actor).unwrap();
    let tab = wb.tabs[0].id;
    let formulas = (1..rows).map(|r| {
        let input = Some(format!("=D{0}*F{0}", r + 1));
        (
            r,
            9,
            CellWrite {
                input,
                ..Default::default()
            },
        )
    });
    let op = wb.prepare_writes(tab, formulas.collect()).unwrap();
    wb.apply(&op, &actor).unwrap();
    wb
}

#[derive(Default)]
struct Seen {
    first: Option<Instant>,
    last: Option<Instant>,
    used: u64,
    reserved: u64,
    processes: usize,
}

/// Looks at LibreOffice's processes until `done`.
fn look(done: &AtomicBool) -> Seen {
    let mut seen = Seen::default();
    while !done.load(Ordering::Relaxed) {
        let (mut used, mut processes) = (0, 0);
        for at in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let at = at.path();
            if !std::fs::read_to_string(at.join("comm")).is_ok_and(|n| n.trim() == "soffice.bin") {
                continue;
            }
            let status = std::fs::read_to_string(at.join("status")).unwrap_or_default();
            let part = |name: &str| {
                let line = status.lines().find_map(|l| l.strip_prefix(name));
                line.and_then(|l| l.trim().strip_suffix(" kB")?.parse::<u64>().ok())
                    .unwrap_or(0)
                    >> 10
            };
            processes += 1;
            used += part("RssAnon:") + part("RssShmem:");
            seen.reserved = seen.reserved.max(part("VmPeak:"));
        }
        if processes > 0 {
            seen.first.get_or_insert_with(Instant::now);
            seen.last = Some(Instant::now());
        }
        seen.used = seen.used.max(used);
        seen.processes = seen.processes.max(processes);
        std::thread::sleep(Duration::from_millis(5));
    }
    seen
}

/// The most memory this whole group of processes had, as the kernel counts it.
fn group_peak() -> u64 {
    let own = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let path = own.trim().strip_prefix("0::").unwrap_or("/");
    ["/sys/fs/cgroup".to_owned() + path, "/sys/fs/cgroup".into()]
        .iter()
        .find_map(|p| {
            std::fs::read_to_string(Path::new(p).join("memory.peak"))
                .ok()?
                .trim()
                .parse::<u64>()
                .ok()
        })
        .unwrap_or(0)
        >> 20
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (rows, cols): (u32, u32) = (args[2].parse().unwrap(), args[3].parse().unwrap());
    let file = |ext: &str| Path::new(&args[1]).join(format!("{rows}x{cols}.{ext}"));
    let sandbox = SandboxMode::parse(&std::env::var("CALC_CODE_SANDBOX").unwrap()).unwrap();
    let mut cfg = RunnerConfig::new("python3", sandbox);
    if args[0] == "make" {
        cfg.limits.timeout = Duration::from_secs(900);
        cfg.limits.memory_bytes = 12 << 30;
        let (runner, wb) = (Runner::new(cfg), workbook(rows, cols));
        for format in [Format::Xls, Format::Ods] {
            let bytes = runner
                .export_file(&wb, format, &ExportOptions::default())
                .unwrap();
            std::fs::write(file(format.extension()), bytes).unwrap();
        }
        return;
    }
    let runner = Runner::new(cfg);
    let format = [Format::Xls, Format::Ods, Format::Pdf]
        .into_iter()
        .find(|f| f.extension() == args[4])
        .unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let watching = |done: Arc<AtomicBool>| std::thread::spawn(move || look(&done));
    let (result, looking, size) = if args[5] == "in" {
        let bytes = std::fs::read(file(&args[4])).unwrap();
        let looking = watching(done.clone());
        let result = runner
            .import_file(format, &bytes, &ImportOptions::default())
            .map(|opened| {
                let columns = &opened.tabs[0].1.columns;
                assert_eq!(columns.len(), cols as usize, "columns");
                assert_eq!(columns[1].values.len(), rows as usize, "rows");
            });
        (result, looking, bytes.len())
    } else {
        let wb = workbook(rows, cols);
        let looking = watching(done.clone());
        let mut size = 0;
        let result = runner
            .export_file(&wb, format, &ExportOptions::default())
            .map(|bytes| size = bytes.len());
        (result, looking, size)
    };
    done.store(true, Ordering::Relaxed);
    let seen = looking.join().unwrap();
    let time = seen
        .first
        .zip(seen.last)
        .map_or(0.0, |(a, b)| (b - a).as_secs_f64());
    let said = result
        .as_ref()
        .err()
        .map(|e| {
            format!("{} {} {}", e.message, e.stdout, e.stderr)
                .replace('\n', " ")
                .chars()
                .take(260)
                .collect::<String>()
        })
        .unwrap_or_default();
    println!(
        "{} | {} | {time:.1} s | used {} MB | reserved {} MB | {} processes | all together {} MB | file {:.1} MB | {said}",
        if result.is_ok() { "OK" } else { "REFUSED" },
        rows * cols,
        seen.used,
        seen.reserved,
        seen.processes,
        group_peak(),
        size as f64 / 1e6
    );
    std::process::exit(i32::from(result.is_err()));
}
