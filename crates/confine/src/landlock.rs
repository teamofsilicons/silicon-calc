//! Landlock: a process gives up its access to files for good, for itself and everything it starts.
//! The numbers and structures are the kernel's (linux/landlock.h).

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};

use crate::run::{c_path, ok};

/// Version 2 is in Linux 5.19. Version 1 can't rename from one folder into another, which programs do
/// when they save. What newer versions add (3: truncating, 4: TCP, 6: signals) is used when it is there,
/// and the seccomp filter refuses all of it anyway.
pub const LOWEST_VERSION: i64 = 2;

const CREATE_RULESET: libc::c_long = 444;
const ADD_RULE: libc::c_long = 445;
const RESTRICT_SELF: libc::c_long = 446;
const RULE_PATH_BENEATH: libc::c_int = 1;

const EXECUTE: u64 = 1;
const WRITE_FILE: u64 = 1 << 1;
const READ_FILE: u64 = 1 << 2;
const READ_DIR: u64 = 1 << 3;
const TRUNCATE: u64 = 1 << 14;
const IOCTL_DEV: u64 = 1 << 15;
/// The rights that make sense for one file, not a folder.
const OF_A_FILE: u64 = EXECUTE | WRITE_FILE | READ_FILE | TRUNCATE | IOCTL_DEV;

/// Every right about files that a version knows.
fn all_rights(version: i64) -> u64 {
    let bits = match version {
        ..=1 => 13,
        2 => 14,
        3 | 4 => 15,
        _ => 16,
    };
    (1 << bits) - 1
}

#[repr(C)]
struct Ruleset {
    files: u64,
    network: u64,
    scope: u64,
}

#[repr(C, packed)]
struct PathRule {
    rights: u64,
    parent: libc::c_int,
}

/// The version this kernel has, or 0 when Landlock is missing or switched off.
pub fn version() -> i64 {
    // SAFETY: asks for the version only, with nothing to read or write.
    unsafe { libc::syscall(CREATE_RULESET, std::ptr::null::<Ruleset>(), 0usize, 1u32) }.max(0)
}

pub struct Rules {
    ruleset: OwnedFd,
}

impl Rules {
    pub fn new(read: &[PathBuf], folder: &Path) -> std::io::Result<Rules> {
        let version = version();
        if version < LOWEST_VERSION {
            return Err(std::io::Error::other(format!("this kernel has no usable Landlock (version {version}, {LOWEST_VERSION} is needed)")));
        }
        let all = all_rights(version);
        // Named as handled and given to nobody: TCP, and signals and sockets outside the box.
        let asked = Ruleset { files: all, network: if version >= 4 { 3 } else { 0 }, scope: if version >= 6 { 3 } else { 0 } };
        let size: usize = match version {
            ..=3 => 8,
            4 | 5 => 16,
            _ => 24,
        };
        // SAFETY: the structure outlives the call, and its size is what this version expects.
        let fd = unsafe { libc::syscall(CREATE_RULESET, &raw const asked, size, 0u32) };
        ok(fd)?;
        // SAFETY: the kernel just gave us this descriptor.
        let rules = Rules { ruleset: unsafe { OwnedFd::from_raw_fd(fd as i32) } };
        for path in read {
            rules.allow(path, (EXECUTE | READ_FILE | READ_DIR) & all, true)?;
        }
        rules.allow(Path::new("/dev/null"), (READ_FILE | WRITE_FILE | TRUNCATE) & all, true)?;
        for path in ["/dev/zero", "/dev/random", "/dev/urandom"] {
            rules.allow(Path::new(path), READ_FILE, true)?;
        }
        rules.allow(folder, all, false)?;
        Ok(rules)
    }

    fn allow(&self, path: &Path, rights: u64, may_be_missing: bool) -> std::io::Result<()> {
        // SAFETY: opens a path without reading it, and owns the result.
        let fd = unsafe { libc::open(c_path(path)?.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            return if may_be_missing && error.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(error) };
        }
        // SAFETY: as above.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let rights = if std::fs::metadata(path)?.is_dir() { rights } else { rights & OF_A_FILE };
        let rule = PathRule { rights, parent: fd.as_raw_fd() };
        // SAFETY: the rule and both descriptors outlive the call.
        ok(unsafe { libc::syscall(ADD_RULE, self.ruleset.as_raw_fd(), RULE_PATH_BENEATH, &raw const rule, 0u32) })
    }

    /// In the new process, after the fork.
    pub fn enter(&self) -> std::io::Result<()> {
        // SAFETY: a plain system call on our own descriptor.
        ok(unsafe { libc::syscall(RESTRICT_SELF, self.ruleset.as_raw_fd(), 0u32) })
    }
}
