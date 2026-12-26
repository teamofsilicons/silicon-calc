//! The seccomp filter: the kernel asks it about every system call of the locked-in program and of
//! everything it starts. Of the calls up to [`LAST_REVIEWED`], what is not refused here is allowed. Newer ones
//! answer as on an older kernel that doesn't have them.
//!
//! - **Sockets:** only `AF_UNIX` (LibreOffice talks to itself through one). io_uring can open sockets
//!   past this rule, so it is refused as a whole.
//! - **Signals:** a program may only signal itself. The number of any thread of the server would hit the
//!   whole server, so numbers can't be allowed by a list of bad ones. A program started by the first one
//!   has another number, so even its own `abort` is refused: it still ends, with another error. Files can
//!   also be told to send a signal (`fcntl`, `ioctl`); that is refused too.
//! - **Looking into or changing other processes:** refused.
//! - **Asking whether a path may be written** (`access` with `W_OK` alone): the answer is always no. The
//!   kernel answers that question without Landlock, so `/tmp` would look writable. LibreOffice then tries
//!   to make its socket there, again and again; with a no it uses the folder in `OSL_SOCKET_PATH`.
//! - **Leaving the process group or making a new namespace:** refused, so that ending the group ends
//!   everything.

use crate::run::ok;
use libc::c_long;

const LOAD: u16 = 0x20;
const IF_EQUAL: u16 = 0x15;
const IF_ANY_BIT: u16 = 0x45;
const IF_AT_LEAST: u16 = 0x35;
const ANSWER: u16 = 0x06;

const ALLOW: u32 = 0x7fff_0000;
const KILL: u32 = 0x8000_0000;
const REFUSE: u32 = 0x0005_0000 | libc::EPERM as u32;
const NOT_ALLOWED: u32 = 0x0005_0000 | libc::EACCES as u32;
/// As if the kernel didn't know the call: programs then use an older one, which this filter can judge.
const UNKNOWN: u32 = 0x0005_0000 | libc::ENOSYS as u32;

/// The newest call somebody has looked at for this filter: `fchmodat2`. New kernels bring new calls, with the
/// same numbers on both machines. Before raising this, decide about each one in between.
const LAST_REVIEWED: u32 = 452;

const CALL: u32 = 0;
const MACHINE: u32 = 4;
/// Where the lower half of an argument is (both supported machines are little endian).
const fn argument(n: u32) -> u32 {
    16 + 8 * n
}

#[cfg(target_arch = "aarch64")]
const THIS_MACHINE: u32 = 0xC000_00B7;
#[cfg(target_arch = "x86_64")]
const THIS_MACHINE: u32 = 0xC000_003E;

const REFUSED: &[c_long] = &[
    // Signals to others. `tgkill` is below.
    libc::SYS_kill,
    libc::SYS_tkill,
    libc::SYS_rt_sigqueueinfo,
    libc::SYS_rt_tgsigqueueinfo,
    libc::SYS_pidfd_open,
    libc::SYS_pidfd_send_signal,
    // Other processes: their memory, open files, limits and priority.
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_pidfd_getfd,
    libc::SYS_kcmp,
    libc::SYS_process_madvise,
    libc::SYS_process_mrelease,
    libc::SYS_migrate_pages,
    libc::SYS_move_pages,
    libc::SYS_setpriority,
    libc::SYS_ioprio_set,
    libc::SYS_sched_setaffinity,
    libc::SYS_sched_setattr,
    libc::SYS_sched_setparam,
    libc::SYS_sched_setscheduler,
    // Leaving the group the server ends.
    libc::SYS_setsid,
    libc::SYS_setpgid,
    // Namespaces and mounts.
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_chroot,
    libc::SYS_pivot_root,
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_mount_setattr,
    libc::SYS_move_mount,
    libc::SYS_open_tree,
    libc::SYS_fsopen,
    libc::SYS_fsconfig,
    libc::SYS_fsmount,
    libc::SYS_fspick,
    libc::SYS_open_by_handle_at,
    libc::SYS_name_to_handle_at,
    // Landlock covers opening files for writing. This call truncates by name, which it covers only from version 3.
    libc::SYS_truncate,
    // Memory and queues that stay after the program and that the next one could read.
    libc::SYS_shmget,
    libc::SYS_msgget,
    libc::SYS_semget,
    libc::SYS_mq_open,
    // Parts of the kernel no converter needs.
    libc::SYS_bpf,
    libc::SYS_perf_event_open,
    libc::SYS_userfaultfd,
    libc::SYS_keyctl,
    libc::SYS_add_key,
    libc::SYS_request_key,
    libc::SYS_syslog,
    libc::SYS_quotactl,
    libc::SYS_quotactl_fd,
    libc::SYS_acct,
    libc::SYS_swapon,
    libc::SYS_swapoff,
    libc::SYS_reboot,
    libc::SYS_kexec_load,
    libc::SYS_init_module,
    libc::SYS_finit_module,
    libc::SYS_delete_module,
];

const NOT_KNOWN: &[c_long] = &[
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    // Its flags are in memory, where a filter can't look; `clone` has them in an argument.
    libc::SYS_clone3,
    // Files in memory only, which no limit on the folder would see.
    libc::SYS_memfd_create,
    libc::SYS_memfd_secret,
];

const NEW_NAMESPACES: i32 = libc::CLONE_NEWNS
    | libc::CLONE_NEWCGROUP
    | libc::CLONE_NEWUTS
    | libc::CLONE_NEWIPC
    | libc::CLONE_NEWUSER
    | libc::CLONE_NEWPID
    | libc::CLONE_NEWNET;

pub struct Filter {
    steps: Vec<libc::sock_filter>,
    /// The step that compares with the process's own number, known only after the fork.
    own_number: usize,
}

fn step(code: u16, k: u32, yes: u8, no: u8) -> libc::sock_filter {
    libc::sock_filter { code, jt: yes, jf: no, k }
}

impl Filter {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Filter {
        let mut steps = vec![
            // A program for another machine (32-bit) would have other numbers for the same calls.
            step(LOAD, MACHINE, 0, 0),
            step(IF_EQUAL, THIS_MACHINE, 1, 0),
            step(ANSWER, KILL, 0, 0),
            step(LOAD, CALL, 0, 0),
        ];
        // x86-64 has a second set of numbers for the same calls.
        #[cfg(target_arch = "x86_64")]
        steps.extend([step(IF_AT_LEAST, 0x4000_0000, 0, 1), step(ANSWER, KILL, 0, 0)]);
        steps.extend([step(IF_AT_LEAST, LAST_REVIEWED + 1, 0, 1), step(ANSWER, UNKNOWN, 0, 0)]);
        for (calls, answer) in [(REFUSED, REFUSE), (NOT_KNOWN, UNKNOWN)] {
            for call in calls {
                steps.extend([step(IF_EQUAL, *call as u32, 0, 1), step(ANSWER, answer, 0, 0)]);
            }
        }
        // Allowed with one value of one argument only.
        let mut own_number = 0;
        for (call, at, value) in [
            (libc::SYS_socket, 0, libc::AF_UNIX as u32),
            (libc::SYS_socketpair, 0, libc::AF_UNIX as u32),
            (libc::SYS_prlimit64, 0, 0),
            (libc::SYS_tgkill, 0, 0),
        ] {
            if call == libc::SYS_tgkill {
                own_number = steps.len() + 2;
            }
            steps.extend([
                step(IF_EQUAL, call as u32, 0, 4),
                step(LOAD, argument(at), 0, 0),
                step(IF_EQUAL, value, 0, 1),
                step(ANSWER, ALLOW, 0, 0),
                step(ANSWER, REFUSE, 0, 0),
            ]);
        }
        steps.extend([
            step(IF_EQUAL, libc::SYS_clone as u32, 0, 4),
            step(LOAD, argument(0), 0, 0),
            step(IF_ANY_BIT, NEW_NAMESPACES as u32, 0, 1),
            step(ANSWER, REFUSE, 0, 0),
            step(ANSWER, ALLOW, 0, 0),
        ]);
        for (call, mode) in [
            #[cfg(target_arch = "x86_64")]
            (libc::SYS_access, 1),
            (libc::SYS_faccessat, 2),
            (libc::SYS_faccessat2, 2),
        ] {
            steps.extend([
                step(IF_EQUAL, call as u32, 0, 4),
                step(LOAD, argument(mode), 0, 0),
                step(IF_EQUAL, libc::W_OK as u32, 0, 1),
                step(ANSWER, NOT_ALLOWED, 0, 0),
                step(ANSWER, ALLOW, 0, 0),
            ]);
        }
        // Refused with some values: who gets a file's signal and which one, and typing into a terminal.
        const F_SETSIG: u32 = 10;
        const F_SETOWN_EX: u32 = 15;
        const FIOSETOWN: u32 = 0x8901;
        const SIOCSPGRP: u32 = 0x8902;
        for (call, values) in [
            (libc::SYS_fcntl, [libc::F_SETOWN as u32, F_SETSIG, F_SETOWN_EX]),
            (libc::SYS_ioctl, [FIOSETOWN, SIOCSPGRP, libc::TIOCSTI as u32]),
        ] {
            steps.extend([
                step(IF_EQUAL, call as u32, 0, 6),
                step(LOAD, argument(1), 0, 0),
                step(IF_EQUAL, values[0], 3, 0),
                step(IF_EQUAL, values[1], 2, 0),
                step(IF_EQUAL, values[2], 1, 0),
                step(ANSWER, ALLOW, 0, 0),
                step(ANSWER, REFUSE, 0, 0),
            ]);
        }
        steps.push(step(ANSWER, ALLOW, 0, 0));
        Filter { steps, own_number }
    }

    /// In the new process, after the fork. Its number stays the same when the program starts.
    pub fn enter(&mut self) -> std::io::Result<()> {
        // SAFETY: plain system calls; the steps outlive the call that copies them into the kernel.
        unsafe {
            self.steps[self.own_number].k = libc::getpid() as u32;
            let program = libc::sock_fprog { len: self.steps.len() as u16, filter: self.steps.as_mut_ptr() };
            ok(libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, 0u32, &raw const program))
        }
    }
}
