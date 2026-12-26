//! Watches a running program from outside, for what the kernel has no limit for: how much memory all its
//! processes use together, how much it writes in all its files together, and how many processes it starts.

use std::collections::HashSet;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::run::Limits;

/// Memory fills fast. What it can fill between two looks must still fit into the pod.
const EVERY: Duration = Duration::from_millis(20);

/// Ends when the program used too much, and says what. Never ends otherwise.
pub async fn watch(folder: PathBuf, group: i32, limits: Limits) -> &'static str {
    loop {
        tokio::time::sleep(EVERY).await;
        let (folder, limits) = (folder.clone(), limits.clone());
        if let Ok(Some(what)) = tokio::task::spawn_blocking(move || too_much(&folder, group, &limits)).await {
            return what;
        }
    }
}

fn too_much(folder: &Path, group: i32, limits: &Limits) -> Option<&'static str> {
    let processes = members(group);
    if processes.len() > limits.processes {
        return Some("processes");
    }
    if memory(&processes) > limits.together {
        return Some("memory");
    }
    let Some(size) = size(folder) else { return Some("a folder it shut") };
    if size + deleted(&processes) > limits.folder {
        return Some("disk space");
    }
    if free(folder).is_some_and(|free| free < limits.keep_free) {
        return Some("disk space (there is hardly any left)");
    }
    None
}

/// The space everything in a folder takes; None if a part of it can't be looked at.
fn size(top: &Path) -> Option<u64> {
    let mut total = 0;
    let mut folders = vec![top.to_owned()];
    while let Some(folder) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            // Removed meanwhile.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        for entry in entries.flatten() {
            let about = match entry.metadata() {
                Ok(about) => about,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return None,
            };
            total += about.blocks() * 512;
            if about.is_dir() {
                folders.push(entry.path());
            }
        }
    }
    Some(total)
}

/// The processes of a group. Nothing leaves its group: the filter refuses it.
pub fn members(group: i32) -> Vec<PathBuf> {
    let Ok(all) = std::fs::read_dir("/proc") else { return vec![] };
    all.flatten()
        .filter(|e| e.file_name().as_bytes().iter().all(u8::is_ascii_digit))
        .map(|e| e.path())
        .filter(|process| {
            // "pid (name) state parent group …"; a name can hold spaces and brackets itself.
            std::fs::read_to_string(process.join("stat"))
                .ok()
                .and_then(|stat| stat.rsplit_once(") ").and_then(|(_, rest)| rest.split(' ').nth(2)?.parse::<i32>().ok()))
                == Some(group)
        })
        .collect()
}

/// The memory these processes really use, in bytes, without the files of programs: the kernel can drop those
/// when it needs the space. What two processes share counts twice.
pub fn memory(processes: &[PathBuf]) -> u64 {
    let one = |process: &PathBuf| {
        let status = std::fs::read_to_string(process.join("status")).unwrap_or_default();
        let part = |name: &str| status.lines().find_map(|line| line.strip_prefix(name)?.trim().strip_suffix(" kB")?.parse::<u64>().ok()).unwrap_or(0);
        (part("RssAnon:") + part("RssShmem:")) * 1024
    };
    processes.iter().map(one).sum()
}

/// The space of files that are deleted and still open, which no folder shows.
fn deleted(processes: &[PathBuf]) -> u64 {
    let mut seen = HashSet::new();
    let mut total = 0;
    for process in processes {
        for file in std::fs::read_dir(process.join("fd")).into_iter().flatten().flatten() {
            if let Ok(about) = std::fs::metadata(file.path())
                && about.is_file()
                && about.nlink() == 0
                && seen.insert((about.dev(), about.ino()))
            {
                total += about.blocks() * 512;
            }
        }
    }
    total
}

/// What is left on the disk a folder is on.
fn free(path: &Path) -> Option<u64> {
    let path = crate::run::c_path(path).ok()?;
    // SAFETY: the structure is ours and is only read after the call filled it in.
    unsafe {
        let mut about: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(path.as_ptr(), &mut about) == 0).then(|| about.f_bavail as u64 * about.f_frsize as u64)
    }
}
