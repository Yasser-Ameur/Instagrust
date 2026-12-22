//! The sandbox around every decoder (DESIGN 4.9.5, ADR-58 and ADR-59).
//!
//! A process confines itself through safe APIs and, when the program to run is another binary,
//! replaces itself with that program through `CommandExt::exec`. Landlock domains, seccomp
//! filters, `no_new_privs` and resource limits survive `execve`, so no code runs between `fork`
//! and `exec` and the workspace needs no unsafe code.
//!
//! - The image worker (`snd media-worker <confinement arguments>`) confines itself before it reads
//!   a byte of its request: read on `in`, read and write on `out`, nothing executable, a small
//!   allow list of system calls and no new process or thread.
//! - FFmpeg and ffprobe run as `<launcher> confine <confinement arguments> -- <program> <args>`:
//!   the launcher confines itself with execute rights on that one program and its ELF
//!   interpreter, then execs the program. The interpreter executes any readable ELF file, so the
//!   execute right is not a boundary: what binds a second program is that it inherits the same
//!   domain, filter and limits.
//!
//! Confinement covers the calling thread (Landlock) or every thread (the filters are loaded with
//! `TSYNC`); a process with more than one thread refuses to confine itself, so the entry points
//! must run before any runtime or thread starts.
//!
//! Every decision is a plain function that runs on every target: which paths get which access,
//! which system calls are allowed with which arguments, the per architecture call numbers, which
//! limits apply, and the launcher's argument vector. Only applying them is Linux code: the limits
//! through `rustix::process::setrlimit`, Landlock through `landlock`, the filters through
//! `seccompiler`, all safe functions. None of it has run on Linux yet: the allow lists are written
//! from sources and need the first Linux run, with `--log-denied`, to be tuned.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxSpec {
    pub read_dirs: Vec<PathBuf>,
    pub write_dir: PathBuf,
    pub exec: PathBuf,
    pub memory_bytes: u64,
    pub cpu_seconds: u64,
    pub file_bytes: u64,
    pub open_files: u64,
    pub no_new_processes: bool,
    /// `media.allow_weak_sandbox`: whether a confined process below `Full` may go on.
    pub allow_weak: bool,
    /// Diagnostic mode: calls outside the allow list are logged through `SECCOMP_RET_LOG` and
    /// succeed instead of failing. Only with `allow_weak`; the level is then `Weak`.
    pub log_denied: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxLevel {
    Full,
    Weak,
}

/// What a confined process found it could apply on this kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confinement {
    pub level: SandboxLevel,
    pub detail: String,
}

/// Filesystem access granted to one path beneath the Landlock ruleset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    ReadExecute,
    Read,
    ReadWrite,
}

/// A resource limit DESIGN 4.9.3 and 4.9.4 set with `setrlimit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Limit {
    AddressSpace,
    CpuSeconds,
    FileSize,
    OpenFiles,
    CoreDump,
    Processes,
}

/// The mode of the launcher binary that confines itself and execs a program.
pub const CONFINE: &str = "confine";
/// The mode that confines itself and prints what it could apply, then exits.
pub const CONFINE_PROBE: &str = "confine-probe";
/// The launcher's exit code when it could not confine itself, or the result is weaker than the
/// spec allows; the program never ran.
pub const EXIT_CONFINE_FAILED: i32 = 125;
/// The parent's environment variable that turns on the diagnostic mode of the filters, honoured
/// only when the weak sandbox is allowed.
pub const LOG_DENIED_ENV: &str = "SN_SECCOMP_LOG_DENIED";

/// Library directories a launched program may read (DESIGN 4.9.5).
pub(crate) const SYSTEM_DIRS: [&str; 3] = ["/usr", "/lib", "/lib64"];
/// The dynamic loader's cache, read by every dynamically linked program at start.
pub(crate) const LOADER_CACHE: &str = "/etc/ld.so.cache";

/// The two kinds of confined process the filters are written for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The image worker: single threaded Rust code, no process, no thread, no exec.
    Worker,
    /// The launcher and the program it execs (FFmpeg, ffprobe): threads, one exec.
    Launcher,
}

pub(crate) fn kind(spec: &SandboxSpec) -> Kind {
    if spec.no_new_processes {
        Kind::Worker
    } else {
        Kind::Launcher
    }
}

/// The architectures the filters are written for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
    /// `AUDIT_ARCH_*` of `<linux/audit.h>`: the machine number with the 64 bit and little
    /// endian flags.
    pub(crate) fn audit(self) -> u32 {
        match self {
            Arch::X86_64 => 0xC000_003E,
            Arch::Aarch64 => 0xC000_00B7,
        }
    }

    pub(crate) fn table(self) -> &'static [(&'static str, i64)] {
        match self {
            Arch::X86_64 => syscalls::X86_64,
            Arch::Aarch64 => syscalls::AARCH64,
        }
    }

    pub(crate) fn number(self, name: &str) -> Option<i64> {
        self.table()
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, nr)| *nr)
    }
}

/// The architecture this build runs on, when it is one the filters know.
pub(crate) fn host_arch() -> Option<Arch> {
    if cfg!(target_arch = "x86_64") {
        Some(Arch::X86_64)
    } else if cfg!(target_arch = "aarch64") {
        Some(Arch::Aarch64)
    } else {
        None
    }
}

/// System calls every confined process may make (ADR-59). Sources: the calls glibc 2.39 and the
/// Rust standard library (in the toolchain's `library/std/src/sys/pal/unix`) make for file input
/// and output, memory, signals, time and exit; the published default profiles of Docker and
/// Podman were read as a cross check. `poll` exists on x86_64 only.
pub(crate) const ALLOW_COMMON: &[&str] = &[
    "read",
    "write",
    "readv",
    "writev",
    "pread64",
    "close",
    "fstat",
    "newfstatat",
    "statx",
    "lseek",
    "mmap",
    "munmap",
    "mremap",
    "mprotect",
    "brk",
    "madvise",
    "futex",
    "rt_sigaction",
    "rt_sigprocmask",
    "rt_sigreturn",
    "sigaltstack",
    "exit",
    "exit_group",
    "getrandom",
    "clock_gettime",
    "clock_getres",
    "gettimeofday",
    "openat",
    "mkdirat",
    "fcntl",
    "getpid",
    "gettid",
    "tgkill",
    "kill",
    "prlimit64",
    "sched_yield",
    "ppoll",
    "restart_syscall",
];
/// Calls of the common list that only x86_64 has: `poll` (aarch64 has only `ppoll`) and `mkdir`,
/// which glibc and Rust's `create_dir` make on x86_64 where aarch64 makes `mkdirat`. Landlock
/// limits where a folder can be made.
pub(crate) const ALLOW_COMMON_X86_64_ONLY: &[&str] = &["poll", "mkdir"];
/// Further calls for the launcher and the program it execs: the dynamic loader at start
/// (`set_tid_address`, `set_robust_list`, `rseq`, `faccessat`), glibc threads (`clone` with
/// `CLONE_THREAD`, `clone3` answered `ENOSYS`), FFmpeg's file and HLS output (`pwrite64`,
/// `ftruncate`, `renameat2`, `unlinkat`, `getdents64`), its timing and CPU queries (`getrusage`,
/// `sysinfo`, `sched_getaffinity`, `nanosleep`, `clock_nanosleep`) and the launcher's one exec.
pub(crate) const ALLOW_LAUNCHER: &[&str] = &[
    "execve",
    "clone",
    "clone3",
    "set_robust_list",
    "rseq",
    "set_tid_address",
    "sched_getaffinity",
    "nanosleep",
    "clock_nanosleep",
    "pwrite64",
    "dup",
    "dup3",
    "faccessat",
    "faccessat2",
    "readlinkat",
    "getcwd",
    "uname",
    "getuid",
    "geteuid",
    "getgid",
    "getegid",
    "getppid",
    "renameat2",
    "unlinkat",
    "ftruncate",
    "fsync",
    "fdatasync",
    "getdents64",
    "sysinfo",
    "ioctl",
    "getrusage",
    "renameat",
    "getrlimit",
];
/// Older forms the x86_64 loader and glibc still use, which aarch64 replaced by `*at` calls.
pub(crate) const ALLOW_LAUNCHER_X86_64_ONLY: &[&str] = &[
    "arch_prctl",
    "access",
    "readlink",
    "open",
    "stat",
    "lstat",
    "dup2",
    "time",
    "rename",
    "unlink",
];
/// Calls that kill the process at once: debugging other processes, BPF, io_uring (which opens
/// sockets and files without the calls the filter checks), namespaces, mounts, modules, other
/// processes' memory, user faults, perf, the kernel keyring and file handles.
pub(crate) const KILL: &[&str] = &[
    "ptrace",
    "bpf",
    "io_uring_setup",
    "io_uring_enter",
    "io_uring_register",
    "unshare",
    "setns",
    "mount",
    "umount2",
    "pivot_root",
    "chroot",
    "kexec_load",
    "init_module",
    "finit_module",
    "delete_module",
    "process_vm_readv",
    "process_vm_writev",
    "userfaultfd",
    "perf_event_open",
    "keyctl",
    "add_key",
    "request_key",
    "open_by_handle_at",
];
/// Calls the launcher's filters answer with `ENOSYS`: `clone3` passes its flags through a pointer
/// seccomp cannot read, so it cannot tell a thread from a process; on `ENOSYS` glibc falls back to
/// `clone`, whose flags the filter reads, as container runtimes do.
pub(crate) const ENOSYS_LAUNCHER: &[&str] = &["clone3"];

/// The allow list of a kind on an architecture.
pub(crate) fn allow_list(kind: Kind, arch: Arch) -> Vec<&'static str> {
    let mut names: Vec<&'static str> = ALLOW_COMMON.to_vec();
    if arch == Arch::X86_64 {
        names.extend(ALLOW_COMMON_X86_64_ONLY);
    }
    if kind == Kind::Launcher {
        names.extend(ALLOW_LAUNCHER);
        if arch == Arch::X86_64 {
            names.extend(ALLOW_LAUNCHER_X86_64_ONLY);
        }
    }
    names
}

/// One condition on a system call argument. `wide` compares all 64 bits, otherwise the low 32.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArgCheck {
    /// `(arg & mask) == value`.
    Masked {
        arg: u8,
        mask: u64,
        value: u64,
        wide: bool,
    },
    /// `arg == value`.
    Equals { arg: u8, value: u64, wide: bool },
}

const PROT_EXEC: u64 = 0x4;
const CLONE_THREAD: u64 = 0x0001_0000;
/// `O_ASYNC` and `__O_TMPFILE`, the same on x86_64 and aarch64.
const O_ASYNC: u64 = 0x2000;
const O_TMPFILE_BIT: u64 = 0x0040_0000;
/// The `fcntl` commands a confined program may use, with their sources: `F_GETFD` (Rust std's
/// `sanitize_standard_fds` fallback), `F_SETFD` (glibc and FFmpeg setting close on exec),
/// `F_GETFL` and `F_SETFL` without `O_ASYNC` (glibc and FFmpeg's file protocol reading and setting
/// `O_NONBLOCK`), `F_DUPFD_CLOEXEC` (Rust std's `try_clone`). Refused by omission: `F_SETOWN`,
/// `F_SETOWN_EX`, `F_SETSIG`, `F_SETLEASE`, `F_NOTIFY`, `F_SETPIPE_SZ` and every other command,
/// so a confined process cannot direct signals at another process through `O_ASYNC`.
pub(crate) const FCNTL_COMMANDS: [u64; 4] = [1, 2, 3, 1030];
const F_SETFL: u64 = 4;
/// The `madvise` advice glibc malloc and thread stacks use: `MADV_NORMAL`, `MADV_RANDOM`,
/// `MADV_SEQUENTIAL`, `MADV_WILLNEED`, `MADV_DONTNEED`, `MADV_FREE`, `MADV_HUGEPAGE`,
/// `MADV_NOHUGEPAGE`. Refused: `MADV_HWPOISON`, `MADV_SOFT_OFFLINE`, `MADV_DONTFORK` and the rest.
pub(crate) const MADVISE_ADVICE: [u64; 8] = [0, 1, 2, 3, 4, 8, 14, 15];
/// The `ioctl` requests the launcher's program may make: terminal queries glibc makes on standard
/// streams (`TCGETS`, `TIOCGWINSZ`), `FIONREAD` on a pipe, and `FIONBIO`, `FIOCLEX` on its own
/// descriptors. The same values on x86_64 and aarch64. The image worker makes none.
pub(crate) const IOCTL_REQUESTS: [u64; 5] = [0x5401, 0x5413, 0x541B, 0x5421, 0x5451];
/// The `prctl` options the launcher's program may use: `PR_SET_NAME` and `PR_GET_NAME` (glibc's
/// `pthread_setname_np` on the calling thread, FFmpeg naming its threads). Refused: everything
/// else, among them `PR_SET_DUMPABLE`, `PR_SET_SECCOMP`, the capability options, `PR_SET_MM` and
/// `PR_SET_PTRACER`. The image worker may not call `prctl` at all.
pub(crate) const PRCTL_OPTIONS: [u64; 2] = [15, 16];

fn eq(arg: u8, value: u64) -> ArgCheck {
    ArgCheck::Equals {
        arg,
        value,
        wide: false,
    }
}

fn masked(arg: u8, mask: u64, value: u64) -> ArgCheck {
    ArgCheck::Masked {
        arg,
        mask,
        value,
        wide: false,
    }
}

fn one_of(arg: u8, values: &[u64]) -> Vec<Vec<ArgCheck>> {
    values.iter().map(|v| vec![eq(arg, *v)]).collect()
}

/// Calls allowed only with matching arguments: a call is allowed when any one of its rules has
/// all its checks true. `pid` is the confining process, which keeps its pid across `exec`.
pub(crate) fn arg_rules(
    kind: Kind,
    arch: Arch,
    pid: u32,
) -> Vec<(&'static str, Vec<Vec<ArgCheck>>)> {
    let pid = u64::from(pid);
    let mut fcntl = one_of(1, &FCNTL_COMMANDS);
    fcntl.push(vec![eq(1, F_SETFL), masked(2, O_ASYNC, 0)]);
    let mut rules = vec![
        // Signals only toward this process (glibc's raise and abort use tgkill on themselves).
        ("kill", vec![vec![eq(0, pid)]]),
        ("tgkill", vec![vec![eq(0, pid)]]),
        // Reading a limit (glibc's getrlimit) yes, setting one no.
        (
            "prlimit64",
            vec![
                vec![
                    eq(0, 0),
                    ArgCheck::Equals {
                        arg: 2,
                        value: 0,
                        wide: true,
                    },
                ],
                vec![
                    eq(0, pid),
                    ArgCheck::Equals {
                        arg: 2,
                        value: 0,
                        wide: true,
                    },
                ],
            ],
        ),
        ("fcntl", fcntl),
        ("madvise", one_of(2, &MADVISE_ADVICE)),
        // No anonymous temporary files (`O_TMPFILE`); `O_PATH` stays, under Landlock.
        ("openat", vec![vec![masked(2, O_TMPFILE_BIT, 0)]]),
    ];
    match kind {
        Kind::Worker => {
            // The worker confines itself after Rust's runtime started and its code is mapped, so
            // it needs no new executable memory.
            let no_exec = vec![vec![masked(2, PROT_EXEC, 0)]];
            rules.push(("mmap", no_exec.clone()));
            rules.push(("mprotect", no_exec));
        }
        Kind::Launcher => {
            rules.push((
                "clone",
                vec![vec![ArgCheck::Masked {
                    arg: 0,
                    mask: CLONE_THREAD,
                    value: CLONE_THREAD,
                    wide: true,
                }]],
            ));
            rules.push(("ioctl", one_of(1, &IOCTL_REQUESTS)));
            rules.push(("prctl", one_of(0, &PRCTL_OPTIONS)));
            if arch == Arch::X86_64 {
                rules.push(("open", vec![vec![masked(1, O_TMPFILE_BIT, 0)]]));
            }
        }
    }
    rules
}

/// A classic BPF instruction: code, jump if true, jump if false, operand.
pub(crate) type Insn = (u16, u8, u8, u32);
const RET_KILL_PROCESS: u32 = 0x8000_0000;
const RET_ALLOW: u32 = 0x7FFF_0000;
/// The x32 ABI marks its call numbers with this bit; x32 calls are not x86_64 calls and would
/// bypass the number based rules of the other filters.
pub(crate) const X32_SYSCALL_BIT: u32 = 0x4000_0000;

/// The first filter: kill on another architecture, and kill on any call number at or above
/// `X32_SYSCALL_BIT`; allow everything else to the next filters.
pub(crate) fn guard_program(audit_arch: u32) -> Vec<Insn> {
    vec![
        (0x20, 0, 0, 4),                // load seccomp_data.arch
        (0x15, 1, 0, audit_arch),       // equal: skip the kill
        (0x06, 0, 0, RET_KILL_PROCESS), // another architecture
        (0x20, 0, 0, 0),                // load seccomp_data.nr
        (0x35, 0, 1, X32_SYSCALL_BIT),  // at or above the x32 bit: fall into the kill
        (0x06, 0, 0, RET_KILL_PROCESS), // an x32 call
        (0x06, 0, 0, RET_ALLOW),
    ]
}

/// A description of the filters of a kind on an architecture, for the level's detail.
pub(crate) fn filter_summary(kind: Kind, arch: Arch) -> String {
    let allowed = allow_list(kind, arch)
        .iter()
        .filter(|n| arch.number(n).is_some())
        .count();
    let conditional = arg_rules(kind, arch, 0).len();
    let enosys = if kind == Kind::Launcher {
        ENOSYS_LAUNCHER.len()
    } else {
        0
    };
    format!(
        "{allowed} calls allowed ({conditional} on their arguments), {} killing, {enosys} answered ENOSYS, a guard of {} instructions for {:#x}",
        KILL.len(),
        guard_program(arch.audit()).len(),
        arch.audit()
    )
}

/// The access rules, in the order they are added to the ruleset. A self confined process gets its
/// read directories read only and its write directory read and write, nothing else. A launcher
/// also gets the library directories and the loader cache read only, and read and execute on each
/// of `executables` (the program and its ELF interpreter). Every other path is denied.
pub(crate) fn path_rules(spec: &SandboxSpec, executables: &[PathBuf]) -> Vec<(PathBuf, Access)> {
    let mut rules = Vec::new();
    if !executables.is_empty() {
        rules.extend(SYSTEM_DIRS.iter().map(|d| (PathBuf::from(d), Access::Read)));
        rules.push((PathBuf::from(LOADER_CACHE), Access::Read));
        rules.extend(executables.iter().map(|e| (e.clone(), Access::ReadExecute)));
    }
    rules.extend(spec.read_dirs.iter().map(|d| (d.clone(), Access::Read)));
    rules.push((spec.write_dir.clone(), Access::ReadWrite));
    rules
}

/// The value to set for a limit: never above the hard limit the process inherited, which an
/// unprivileged process cannot raise.
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "read by the Linux confinement; other targets only test it"
    )
)]
pub(crate) fn clamp_limit(wanted: u64, inherited_max: Option<u64>) -> u64 {
    inherited_max.map_or(wanted, |max| wanted.min(max))
}

/// The resource limits of a spec, soft and hard alike, with no core dumps. `RLIMIT_NPROC` is 0
/// only for the image worker. Per `man 2 setrlimit`, the limit is on the number of extant
/// processes (threads, on Linux) of the real user ID of the calling process, and it is checked when
/// that process calls `fork` or `clone`: 0 therefore stops the worker from starting anything
/// without affecting the server or other children, whose own limits are unchanged. FFmpeg starts
/// threads, which count against the same per user total, so any finite value would depend on how
/// many threads the server's user runs at that moment; FFmpeg gets none and its filter refuses new
/// processes instead.
pub(crate) fn rlimits(spec: &SandboxSpec) -> Vec<(Limit, u64)> {
    let mut limits = vec![
        (Limit::AddressSpace, spec.memory_bytes),
        (Limit::CpuSeconds, spec.cpu_seconds),
        (Limit::FileSize, spec.file_bytes),
        (Limit::OpenFiles, spec.open_files),
        (Limit::CoreDump, 0),
    ];
    if spec.no_new_processes {
        limits.push((Limit::Processes, 0));
    }
    limits
}

/// `Full` only when every layer applied: the resource limits, `no_new_privs`, the Landlock
/// filesystem ruleset at ABI 3 or later (below it truncation is not restricted), and the seccomp
/// filters in their refusing mode.
pub(crate) fn level_from(
    limits: bool,
    no_new_privs: bool,
    filesystem: bool,
    seccomp: bool,
) -> SandboxLevel {
    if limits && no_new_privs && filesystem && seccomp {
        SandboxLevel::Full
    } else {
        SandboxLevel::Weak
    }
}

/// Whether the parent asks for the diagnostic mode: only with the weak sandbox allowed and the
/// environment variable `SN_SECCOMP_LOG_DENIED` set to `1`.
pub(crate) fn log_denied_wanted(allow_weak: bool, env: Option<&OsStr>) -> bool {
    allow_weak && env == Some(OsStr::new("1"))
}

/// The working directory of the child: the job directory `work/{job_id}`, which holds the write
/// directory `out`. A write directory without a parent is used itself.
pub(crate) fn working_dir(spec: &SandboxSpec) -> PathBuf {
    spec.write_dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(&spec.write_dir)
        .to_path_buf()
}

/// The path of a 64 bit little endian ELF file's `PT_INTERP` program header, read from the first
/// bytes of the file; None for anything else (a static binary has no interpreter). Bounds checked.
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "read by the Linux launcher; other targets only test it"
    )
)]
pub(crate) fn elf_interpreter(head: &[u8]) -> Option<PathBuf> {
    let u16_at = |at: usize| {
        head.get(at..at + 2)
            .and_then(|b| b.try_into().ok())
            .map(u16::from_le_bytes)
    };
    let u32_at = |at: usize| {
        head.get(at..at + 4)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes)
    };
    let u64_at = |at: usize| {
        head.get(at..at + 8)
            .and_then(|b| b.try_into().ok())
            .map(u64::from_le_bytes)
            .and_then(|v| usize::try_from(v).ok())
    };
    if head.get(..6)? != b"\x7fELF\x02\x01" {
        return None;
    }
    let phoff = u64_at(0x20)?;
    let phentsize = usize::from(u16_at(0x36)?);
    let phnum = usize::from(u16_at(0x38)?);
    (0..phnum).find_map(|i| {
        let ph = phoff.checked_add(i.checked_mul(phentsize)?)?;
        if u32_at(ph)? != 3 {
            return None;
        }
        let offset = u64_at(ph.checked_add(8)?)?;
        let size = u64_at(ph.checked_add(32)?)?;
        let raw = head.get(offset..offset.checked_add(size)?)?;
        let path = raw.split(|b| *b == 0).next()?;
        // An ELF interpreter is a unix path, absolute whatever the host this runs on.
        let path = std::str::from_utf8(path).ok()?;
        path.starts_with('/').then(|| PathBuf::from(path))
    })
}

/// The launcher's arguments for a spec: `--read <dir>` for each read directory, `--write <dir>`,
/// the four limits, the flags when set, and `-- <program>` when there is a program to exec. The
/// spec travels in arguments, never in the environment of the program.
pub fn launcher_args(spec: &SandboxSpec, program: Option<&Path>) -> Vec<OsString> {
    let mut a: Vec<OsString> = Vec::new();
    for dir in &spec.read_dirs {
        a.push("--read".into());
        a.push(dir.clone().into());
    }
    a.push("--write".into());
    a.push(spec.write_dir.clone().into());
    for (flag, value) in [
        ("--memory", spec.memory_bytes),
        ("--cpu", spec.cpu_seconds),
        ("--fsize", spec.file_bytes),
        ("--nofile", spec.open_files),
    ] {
        a.push(flag.into());
        a.push(value.to_string().into());
    }
    for (flag, on) in [
        ("--no-new-processes", spec.no_new_processes),
        ("--allow-weak", spec.allow_weak),
        ("--log-denied", spec.log_denied),
    ] {
        if on {
            a.push(flag.into());
        }
    }
    if let Some(program) = program {
        a.push("--".into());
        a.push(program.into());
    }
    a
}

/// A program to exec and its arguments.
pub type Launch = (PathBuf, Vec<OsString>);

/// Reads the arguments `launcher_args` writes, followed by the program's own arguments. The
/// spec's `exec` is the program, or empty without one.
pub fn parse_launcher_args(args: &[OsString]) -> Result<(SandboxSpec, Option<Launch>), String> {
    let mut spec = SandboxSpec {
        read_dirs: Vec::new(),
        write_dir: PathBuf::new(),
        exec: PathBuf::new(),
        memory_bytes: 0,
        cpu_seconds: 0,
        file_bytes: 0,
        open_files: 0,
        no_new_processes: false,
        allow_weak: false,
        log_denied: false,
    };
    let mut write = None;
    let mut seen = [false; 4];
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let flag = arg.to_str().ok_or("a confinement flag is not UTF-8")?;
        match flag {
            "--read" => spec
                .read_dirs
                .push(PathBuf::from(next_value(&mut it, flag)?)),
            "--write" => write = Some(PathBuf::from(next_value(&mut it, flag)?)),
            "--memory" | "--cpu" | "--fsize" | "--nofile" => {
                let value = next_value(&mut it, flag)?
                    .to_str()
                    .and_then(|v| v.parse::<u64>().ok())
                    .ok_or_else(|| format!("{flag} needs a number"))?;
                let (slot, field) = match flag {
                    "--memory" => (0, &mut spec.memory_bytes),
                    "--cpu" => (1, &mut spec.cpu_seconds),
                    "--fsize" => (2, &mut spec.file_bytes),
                    _ => (3, &mut spec.open_files),
                };
                *field = value;
                if let Some(s) = seen.get_mut(slot) {
                    *s = true;
                }
            }
            "--no-new-processes" => spec.no_new_processes = true,
            "--allow-weak" => spec.allow_weak = true,
            "--log-denied" => spec.log_denied = true,
            "--" => {
                let program = PathBuf::from(it.next().ok_or("-- needs a program")?);
                spec.exec = program.clone();
                return finish(spec, write, seen, Some((program, it.cloned().collect())));
            }
            other => return Err(format!("unknown confinement flag {other:?}")),
        }
    }
    finish(spec, write, seen, None)
}

fn next_value<'a>(
    it: &mut std::slice::Iter<'a, OsString>,
    flag: &str,
) -> Result<&'a OsString, String> {
    it.next().ok_or_else(|| format!("{flag} needs a value"))
}

fn finish(
    mut spec: SandboxSpec,
    write: Option<PathBuf>,
    seen: [bool; 4],
    launch: Option<Launch>,
) -> Result<(SandboxSpec, Option<Launch>), String> {
    spec.write_dir = write.ok_or("--write is missing")?;
    if seen.contains(&false) {
        return Err("a limit is missing".to_string());
    }
    if spec.log_denied && !spec.allow_weak {
        return Err("--log-denied needs --allow-weak".to_string());
    }
    Ok((spec, launch))
}

/// Confines the calling process for the rest of its life and reports what applied. On Linux, in
/// order: the resource limits, Landlock (with `no_new_privs`), then the seccomp filters. A layer
/// the kernel cannot apply makes the level `Weak` with the reason in the detail; only a process
/// with more than one thread is refused outright. Other targets: nothing, and the level is `Weak`.
pub fn confine_self(spec: &SandboxSpec) -> Result<Confinement, String> {
    confine(spec, &[])
}

fn confine(spec: &SandboxSpec, executables: &[PathBuf]) -> Result<Confinement, String> {
    #[cfg(target_os = "linux")]
    {
        linux::confine(spec, executables)
    }
    #[cfg(not(target_os = "linux"))]
    {
        // Nothing is applied; the detail says what Linux would have applied.
        let filters = host_arch().map_or_else(
            || "no filter tables".to_string(),
            |arch| filter_summary(kind(spec), arch),
        );
        let detail = format!(
            "no sandbox on this target: {} path rules, {} limits and filters of {filters} not applied",
            path_rules(spec, executables).len(),
            rlimits(spec).len()
        );
        Ok(Confinement {
            level: level_from(false, false, false, false),
            detail,
        })
    }
}

/// Confines the calling process with execute rights on `program` and its ELF interpreter only,
/// then replaces it with `program`. Returns only on failure, including a level below what the
/// spec allows.
pub fn confine_and_exec(spec: &SandboxSpec, program: &Path, args: &[OsString]) -> std::io::Error {
    #[cfg(target_os = "linux")]
    {
        use std::io::Read;
        use std::os::unix::process::CommandExt;
        let mut head = Vec::new();
        let read =
            std::fs::File::open(program).and_then(|f| f.take(64 * 1024).read_to_end(&mut head));
        if let Err(e) = read {
            return e;
        }
        let mut executables = vec![program.to_path_buf()];
        executables.extend(elf_interpreter(&head));
        let confinement = match confine(spec, &executables) {
            Ok(c) => c,
            Err(e) => return std::io::Error::other(e),
        };
        if confinement.level == SandboxLevel::Weak && !spec.allow_weak {
            return std::io::Error::other(format!("sandbox weak: {}", confinement.detail));
        }
        std::process::Command::new(program).args(args).exec()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (spec, program, args);
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "the confining launcher exists only on Linux",
        )
    }
}

/// For a self confined process: reads the spec from its arguments, confines, and refuses a level
/// below what the spec allows.
pub fn confine_from_args(args: &[OsString]) -> Result<Confinement, String> {
    let (spec, launch) = parse_launcher_args(args)?;
    if launch.is_some() {
        return Err("a self confined process takes no program".to_string());
    }
    let confinement = confine_self(&spec)?;
    if confinement.level == SandboxLevel::Weak && !spec.allow_weak {
        return Err(format!("sandbox weak: {}", confinement.detail));
    }
    Ok(confinement)
}

/// The launcher modes of the media binary (`snd`, or the tests' harness). `args` excludes the
/// program name. Returns the exit code when `args` names a launcher mode, None otherwise.
pub fn launcher_main(args: &[OsString]) -> Option<i32> {
    let mode = args.first().and_then(|a| a.to_str())?;
    let rest = args.get(1..).unwrap_or_default();
    match mode {
        CONFINE => {
            let error = match parse_launcher_args(rest) {
                Ok((spec, Some((program, program_args)))) => {
                    confine_and_exec(&spec, &program, &program_args).to_string()
                }
                Ok((_, None)) => "confine needs -- and a program".to_string(),
                Err(e) => e,
            };
            eprintln!("confine: {error}");
            Some(EXIT_CONFINE_FAILED)
        }
        CONFINE_PROBE => {
            let report = parse_launcher_args(rest).and_then(|(spec, _)| confine_self(&spec));
            match report {
                Ok(c) => {
                    println!("{} {}", level_word(c.level), c.detail);
                    Some(0)
                }
                Err(e) => {
                    println!("weak confinement failed: {e}");
                    Some(1)
                }
            }
        }
        _ => None,
    }
}

fn level_word(level: SandboxLevel) -> &'static str {
    match level {
        SandboxLevel::Full => "full",
        SandboxLevel::Weak => "weak",
    }
}

/// Reads a probe's output line: `full <detail>` or `weak <detail>`. Anything else is weak.
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "the parent probes on Linux only; other targets only test it"
    )
)]
pub(crate) fn parse_probe(stdout: &[u8]) -> Confinement {
    let text = String::from_utf8_lossy(stdout);
    let line = text.lines().next().unwrap_or_default();
    match line.split_once(' ') {
        Some(("full", detail)) => Confinement {
            level: SandboxLevel::Full,
            detail: detail.to_string(),
        },
        Some(("weak", detail)) => Confinement {
            level: SandboxLevel::Weak,
            detail: detail.to_string(),
        },
        _ => Confinement {
            level: SandboxLevel::Weak,
            detail: format!("unreadable probe output {line:?}"),
        },
    }
}

/// The program that serves as image worker and as launcher: the current executable (`snd`). Env
/// `SN_MEDIA_WORKER_BIN` names another only in this crate's test build or when the weak sandbox is
/// allowed (`allow_weak`, development only; the tests point it at their harness binary), so a
/// production deployment never runs a program its environment names.
pub fn launcher_program(allow_weak: bool) -> Result<PathBuf, String> {
    match std::env::var_os("SN_MEDIA_WORKER_BIN") {
        Some(p) if cfg!(test) || allow_weak => Ok(PathBuf::from(p)),
        _ => std::env::current_exe().map_err(|e| format!("locate the media binary: {e}")),
    }
}

/// What a confined process can apply on this machine, found once by running the launcher
/// (`launcher_program(allow_weak)`) in its probe mode: the parent never assumes it. Other targets:
/// `Weak`, without a probe.
pub fn probe(allow_weak: bool) -> &'static Confinement {
    static WEAK_ALLOWED: OnceLock<Confinement> = OnceLock::new();
    static STRICT: OnceLock<Confinement> = OnceLock::new();
    let slot = if allow_weak { &WEAK_ALLOWED } else { &STRICT };
    slot.get_or_init(|| run_probe(allow_weak))
}

/// How long the parent waits for the probe before it kills it and reports `Weak`.
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "the parent probes on Linux only")
)]
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg_attr(
    not(target_os = "linux"),
    allow(unused_variables, reason = "the parent probes on Linux only")
)]
fn run_probe(allow_weak: bool) -> Confinement {
    #[cfg(target_os = "linux")]
    {
        use std::io::Read;
        let weak = |detail: String| Confinement {
            level: SandboxLevel::Weak,
            detail,
        };
        let program = match launcher_program(allow_weak) {
            Ok(p) => p,
            Err(e) => return weak(e),
        };
        let spec = SandboxSpec {
            read_dirs: Vec::new(),
            write_dir: std::env::temp_dir(),
            exec: program.clone(),
            memory_bytes: 512 << 20,
            cpu_seconds: 5,
            file_bytes: 1 << 20,
            open_files: 32,
            no_new_processes: true,
            allow_weak: true,
            log_denied: false,
        };
        let child = std::process::Command::new(&program)
            .arg(CONFINE_PROBE)
            .args(launcher_args(&spec, None))
            .env_clear()
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => return weak(format!("probe of {} failed: {e}", program.display())),
        };
        let started = std::time::Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if started.elapsed() < PROBE_TIMEOUT => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return weak(format!(
                        "probe of {} did not answer in time",
                        program.display()
                    ));
                }
            }
        }
        let mut out = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            let _ = stdout.take(64 * 1024).read_to_end(&mut out);
        }
        parse_probe(&out)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Confinement {
            level: SandboxLevel::Weak,
            detail: "no sandbox on this target".to_string(),
        }
    }
}

/// The level `probe(allow_weak)` found.
pub fn level(allow_weak: bool) -> SandboxLevel {
    probe(allow_weak).level
}

/// A spec checked in the parent before any spawn, with the launcher located.
#[derive(Debug)]
pub struct Prepared {
    spec: SandboxSpec,
    cwd: PathBuf,
    launcher: PathBuf,
}

/// Checks the spec's directories and program, and locates the launcher. Other targets have no
/// sandbox, so a spec that does not allow a weak one is refused here.
pub fn prepare(spec: &SandboxSpec) -> Result<Prepared, String> {
    if !spec.write_dir.is_dir() {
        return Err(format!(
            "sandbox write directory {} is not a directory",
            spec.write_dir.display()
        ));
    }
    if let Some(missing) = spec.read_dirs.iter().find(|d| !d.is_dir()) {
        return Err(format!(
            "sandbox read directory {} is not a directory",
            missing.display()
        ));
    }
    if !spec.exec.is_file() {
        return Err(format!(
            "sandbox program {} is not a file",
            spec.exec.display()
        ));
    }
    if !cfg!(target_os = "linux") && !spec.allow_weak {
        return Err(
            "no sandbox on this target: it is weak and media.allow_weak_sandbox is false"
                .to_string(),
        );
    }
    Ok(Prepared {
        spec: spec.clone(),
        cwd: working_dir(spec),
        launcher: launcher_program(spec.allow_weak)?,
    })
}

/// The child's environment is cleared but for `MALLOC_ARENA_MAX=2`, which keeps glibc from
/// reserving an arena of address space per thread (DESIGN 4.9.4).
fn base_command(prepared: &Prepared, program: &Path) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(program);
    cmd.env_clear()
        .env("MALLOC_ARENA_MAX", "2")
        .current_dir(&prepared.cwd)
        .kill_on_drop(true);
    // A Ctrl-C in the server's console reaches every process of its process group. A child in
    // a group of its own ignores it, so the stop reaches only the server, whose job runner lets
    // the work in flight finish. On Linux, systemd's `KillMode=mixed` does the same for SIGTERM.
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    cmd
}

/// The process creation flag that puts a child in a process group of its own.
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// The command that runs `program` confined: on Linux `<launcher> confine <spec> -- <program>`,
/// to which the caller appends the program's arguments; on other targets the program itself.
pub fn command(prepared: &Prepared, program: &Path) -> tokio::process::Command {
    if cfg!(target_os = "linux") {
        let mut cmd = base_command(prepared, &prepared.launcher);
        cmd.arg(CONFINE)
            .args(launcher_args(&prepared.spec, Some(program)));
        cmd
    } else {
        base_command(prepared, program)
    }
}

/// The command for a program that confines itself from its arguments: `<program> <mode> <spec>`.
pub fn self_confined_command(
    prepared: &Prepared,
    program: &Path,
    mode: &str,
) -> tokio::process::Command {
    let mut cmd = base_command(prepared, program);
    cmd.arg(mode).args(launcher_args(&prepared.spec, None));
    cmd
}

/// The largest file a parent reads back from a child written tree through `open_child_output`.
pub const MAX_CHILD_FILE_BYTES: u64 = 64 << 20;

/// Opens `root/relative` inside a tree a confined child wrote, for every reader of such a tree
/// (this crate's checks and the upload step that stores rung playlists and segments): `relative`
/// must be plain components only; every intermediate component must be a real directory (not a
/// link, junction or other reparse point), checked by `symlink_metadata` one component at a time;
/// the final name must be a regular file, not a link or reparse point, with one name on unix,
/// writable by the server, of at most `MAX_CHILD_FILE_BYTES`; it is opened without following a
/// link (`O_NOFOLLOW` and `O_NONBLOCK` on Linux, `FILE_FLAG_OPEN_REPARSE_POINT` on Windows) and the
/// open file is checked again, on unix against the device and inode seen first. Call it after the
/// child has exited, so nothing changes the intermediate folders between the walk and the open.
/// Windows has no stable link count in std and the workspace forbids unsafe code, so a hard link
/// there is not detected; Windows is a development target only.
pub fn open_child_output(root: &Path, relative: &Path) -> std::io::Result<std::fs::File> {
    open_child_output_capped(root, relative, MAX_CHILD_FILE_BYTES).map(|(file, _)| file)
}

/// `open_child_output` with a size cap of the caller's, returning the file's length too.
pub(crate) fn open_child_output_capped(
    root: &Path,
    relative: &Path,
    max_bytes: u64,
) -> std::io::Result<(std::fs::File, u64)> {
    use std::path::Component;
    let refuse = |what: String| std::io::Error::new(std::io::ErrorKind::InvalidInput, what);
    let parts: Vec<&OsStr> = relative
        .components()
        .map(|c| match c {
            Component::Normal(part) => Ok(part),
            _ => Err(refuse(format!(
                "{} is not a plain relative path",
                relative.display()
            ))),
        })
        .collect::<Result<_, _>>()?;
    let (last, dirs) = parts
        .split_last()
        .ok_or_else(|| refuse("an empty path".to_string()))?;
    let mut path = root.to_path_buf();
    for dir in dirs {
        path.push(dir);
        check_child_dir(&path)?;
    }
    path.push(last);
    let before = std::fs::symlink_metadata(&path)?;
    check_child_file(&before, max_bytes).map_err(refuse)?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(&path)?;
    let after = file.metadata()?;
    check_child_file(&after, max_bytes).map_err(refuse)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
            return Err(refuse("replaced while it was opened".to_string()));
        }
    }
    Ok((file, after.len()))
}

/// A real directory inside a child written tree: not a link, junction or other reparse point.
pub(crate) fn check_child_dir(path: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_dir() || is_reparse_point(&meta) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a real directory", path.display()),
        ));
    }
    Ok(())
}

#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// True for a Windows reparse point (junctions and symbolic links among them); never on unix,
/// where `symlink_metadata` reports a link as a link.
pub(crate) fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn check_child_file(meta: &std::fs::Metadata, max_bytes: u64) -> Result<(), String> {
    if !meta.file_type().is_file() || is_reparse_point(meta) {
        return Err("not a regular file".to_string());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(format!("{} names", meta.nlink()));
        }
    }
    if meta.permissions().readonly() {
        return Err("not writable by the server".to_string());
    }
    if meta.len() > max_bytes {
        return Err(format!("{} bytes, over {max_bytes}", meta.len()));
    }
    Ok(())
}

/// System call numbers per architecture, copied from the `libc` crate 0.2.191 (and three arm64
/// numbers that crate lacks, marked below)
/// (`src/unix/linux_like/linux/gnu/b64/x86_64/not_x32.rs` and `.../aarch64/mod.rs`) for the names
/// the filters use. On Linux a test checks the host's table against `libc::SYS_*`.
pub(crate) mod syscalls {
    pub(crate) const X86_64: &[(&str, i64)] = &[
        ("read", 0),
        ("write", 1),
        ("readv", 19),
        ("writev", 20),
        ("pread64", 17),
        ("close", 3),
        ("fstat", 5),
        ("newfstatat", 262),
        ("statx", 332),
        ("lseek", 8),
        ("mmap", 9),
        ("munmap", 11),
        ("mremap", 25),
        ("mprotect", 10),
        ("brk", 12),
        ("madvise", 28),
        ("futex", 202),
        ("rt_sigaction", 13),
        ("rt_sigprocmask", 14),
        ("rt_sigreturn", 15),
        ("sigaltstack", 131),
        ("exit", 60),
        ("exit_group", 231),
        ("getrandom", 318),
        ("clock_gettime", 228),
        ("clock_getres", 229),
        ("gettimeofday", 96),
        ("openat", 257),
        ("mkdirat", 258),
        ("fcntl", 72),
        ("getpid", 39),
        ("gettid", 186),
        ("tgkill", 234),
        ("kill", 62),
        ("prlimit64", 302),
        ("sched_yield", 24),
        ("ppoll", 271),
        ("restart_syscall", 219),
        ("poll", 7),
        ("execve", 59),
        ("clone", 56),
        ("clone3", 435),
        ("set_robust_list", 273),
        ("rseq", 334),
        ("set_tid_address", 218),
        ("sched_getaffinity", 204),
        ("nanosleep", 35),
        ("clock_nanosleep", 230),
        ("pwrite64", 18),
        ("dup", 32),
        ("dup3", 292),
        ("faccessat", 269),
        ("faccessat2", 439),
        ("readlinkat", 267),
        ("getcwd", 79),
        ("uname", 63),
        ("getuid", 102),
        ("geteuid", 107),
        ("getgid", 104),
        ("getegid", 108),
        ("getppid", 110),
        ("renameat", 264),
        ("renameat2", 316),
        ("unlinkat", 263),
        ("ftruncate", 77),
        ("fsync", 74),
        ("fdatasync", 75),
        ("getdents64", 217),
        ("sysinfo", 99),
        ("ioctl", 16),
        ("getrusage", 98),
        ("arch_prctl", 158),
        ("access", 21),
        ("readlink", 89),
        ("open", 2),
        ("stat", 4),
        ("lstat", 6),
        ("dup2", 33),
        ("getrlimit", 97),
        ("time", 201),
        ("mkdir", 83),
        ("rename", 82),
        ("unlink", 87),
        ("fork", 57),
        ("vfork", 58),
        ("execveat", 322),
        ("setrlimit", 160),
        ("socket", 41),
        ("socketpair", 53),
        ("connect", 42),
        ("bind", 49),
        ("listen", 50),
        ("accept", 43),
        ("accept4", 288),
        ("ptrace", 101),
        ("bpf", 321),
        ("io_uring_setup", 425),
        ("io_uring_enter", 426),
        ("io_uring_register", 427),
        ("unshare", 272),
        ("setns", 308),
        ("mount", 165),
        ("umount2", 166),
        ("pivot_root", 155),
        ("chroot", 161),
        ("kexec_load", 246),
        ("init_module", 175),
        ("finit_module", 313),
        ("delete_module", 176),
        ("process_vm_readv", 310),
        ("process_vm_writev", 311),
        ("userfaultfd", 323),
        ("perf_event_open", 298),
        ("keyctl", 250),
        ("add_key", 248),
        ("request_key", 249),
        ("open_by_handle_at", 304),
        ("pidfd_send_signal", 424),
        ("memfd_create", 319),
        ("prctl", 157),
    ];
    pub(crate) const AARCH64: &[(&str, i64)] = &[
        ("read", 63),
        ("write", 64),
        ("readv", 65),
        ("writev", 66),
        ("pread64", 67),
        ("close", 57),
        ("fstat", 80),
        ("newfstatat", 79),
        ("statx", 291),
        ("lseek", 62),
        ("mmap", 222),
        ("munmap", 215),
        ("mremap", 216),
        ("mprotect", 226),
        ("brk", 214),
        ("madvise", 233),
        ("futex", 98),
        ("rt_sigaction", 134),
        ("rt_sigprocmask", 135),
        ("rt_sigreturn", 139),
        ("sigaltstack", 132),
        ("exit", 93),
        ("exit_group", 94),
        ("getrandom", 278),
        ("clock_gettime", 113),
        ("clock_getres", 114),
        ("gettimeofday", 169),
        ("openat", 56),
        ("mkdirat", 34),
        ("fcntl", 25),
        ("getpid", 172),
        ("gettid", 178),
        ("tgkill", 131),
        ("kill", 129),
        ("prlimit64", 261),
        ("sched_yield", 124),
        ("ppoll", 73),
        ("restart_syscall", 128),
        ("execve", 221),
        ("clone", 220),
        ("clone3", 435),
        ("set_robust_list", 99),
        ("rseq", 293),
        ("set_tid_address", 96),
        ("sched_getaffinity", 123),
        ("nanosleep", 101),
        ("clock_nanosleep", 115),
        ("pwrite64", 68),
        ("dup", 23),
        ("dup3", 24),
        ("faccessat", 48),
        ("faccessat2", 439),
        ("readlinkat", 78),
        ("getcwd", 17),
        ("uname", 160),
        ("getuid", 174),
        ("geteuid", 175),
        ("getgid", 176),
        ("getegid", 177),
        ("getppid", 173),
        ("renameat2", 276),
        ("unlinkat", 35),
        ("ftruncate", 46),
        ("fsync", 82),
        ("fdatasync", 83),
        ("getdents64", 61),
        ("sysinfo", 179),
        ("ioctl", 29),
        ("getrusage", 165),
        ("execveat", 281),
        ("socket", 198),
        ("socketpair", 199),
        ("connect", 203),
        ("bind", 200),
        ("listen", 201),
        ("accept", 202),
        ("accept4", 242),
        ("ptrace", 117),
        ("bpf", 280),
        ("io_uring_setup", 425),
        ("io_uring_enter", 426),
        ("io_uring_register", 427),
        ("unshare", 97),
        ("setns", 268),
        ("mount", 40),
        ("umount2", 39),
        ("pivot_root", 41),
        ("chroot", 51),
        ("kexec_load", 104),
        ("init_module", 105),
        ("finit_module", 273),
        ("delete_module", 106),
        ("process_vm_readv", 270),
        ("process_vm_writev", 271),
        ("userfaultfd", 282),
        ("perf_event_open", 241),
        ("keyctl", 219),
        ("add_key", 217),
        ("request_key", 218),
        ("open_by_handle_at", 265),
        ("pidfd_send_signal", 424),
        ("memfd_create", 279),
        ("prctl", 167),
        // Not in the libc crate's aarch64 table, but in the kernel's arm64 table
        // (`__ARCH_WANT_RENAMEAT`, `__ARCH_WANT_SET_GET_RLIMIT` in arch/arm64/include/uapi/asm/unistd.h).
        ("renameat", 38),
        ("getrlimit", 163),
        ("setrlimit", 164),
    ];
}

#[cfg(target_os = "linux")]
mod linux {
    //! Applies a spec to the calling process.

    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use landlock::{
        ABI, Access as _, AccessFs, AccessNet, BitFlags, LandlockStatus, PathBeneath, PathFd,
        RestrictionStatus, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetStatus, Scope,
    };
    use seccompiler::{
        BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
        SeccompRule, TargetArch, sock_filter,
    };

    use super::{
        Access, Arch, ArgCheck, Confinement, Kind, LOADER_CACHE, SYSTEM_DIRS, SandboxSpec,
    };

    /// The rights asked for; an older kernel gets the subset it knows (best effort). The
    /// filesystem counts as enforced from ABI 3, the network from ABI 4, the scopes from ABI 6.
    const ABI_ASKED: ABI = ABI::V6;

    /// What Landlock applied.
    struct Landlocked {
        abi: String,
        no_new_privs: bool,
        filesystem: bool,
        network: bool,
        scopes: bool,
    }

    /// Refuses a process with more than one thread (Landlock binds only the calling thread), then
    /// applies the limits, Landlock and the filters. A layer that fails is recorded and makes the
    /// level `Weak`; the following layers are still applied.
    pub(super) fn confine(
        spec: &SandboxSpec,
        executables: &[PathBuf],
    ) -> Result<Confinement, String> {
        let threads = std::fs::read_dir("/proc/self/task")
            .map_err(|e| format!("count threads: {e}"))?
            .count();
        if threads != 1 {
            return Err(format!(
                "{threads} threads: confine before any thread starts"
            ));
        }
        let mut notes: Vec<String> = Vec::new();
        let limits = super::rlimits(spec);
        let mut limits_set = true;
        for (limit, wanted) in &limits {
            if let Err(e) = set_limit(*limit, *wanted) {
                limits_set = false;
                notes.push(e);
            }
        }
        let landlocked = match landlock(&super::path_rules(spec, executables)) {
            Ok(status) => landlocked(&status),
            Err(e) => {
                notes.push(e);
                Landlocked {
                    abi: "failed".to_string(),
                    no_new_privs: false,
                    filesystem: false,
                    network: false,
                    scopes: false,
                }
            }
        };
        let filters = match load_filters(spec) {
            Ok(()) => true,
            Err(e) => {
                notes.push(e);
                false
            }
        };
        let on = |b: bool| if b { "enforced" } else { "not enforced" };
        let mut detail = format!(
            "resource limits: {} {}; no_new_privs: {}; landlock {}: filesystem {}, network {}, scopes {}; seccomp: {}",
            limits.len(),
            if limits_set { "applied" } else { "not applied" },
            landlocked.no_new_privs,
            landlocked.abi,
            on(landlocked.filesystem),
            on(landlocked.network),
            on(landlocked.scopes),
            match (filters, spec.log_denied) {
                (true, false) => "allow list enforced",
                (true, true) => "allow list in log mode",
                (false, _) => "not loaded",
            },
        );
        if let Some(arch) = super::host_arch() {
            detail.push_str(" (");
            detail.push_str(&super::filter_summary(super::kind(spec), arch));
            detail.push(')');
        }
        for note in notes {
            detail.push_str("; ");
            detail.push_str(&note);
        }
        let level = super::level_from(
            limits_set,
            landlocked.no_new_privs,
            landlocked.filesystem,
            filters && !spec.log_denied,
        );
        Ok(Confinement { level, detail })
    }

    fn landlocked(status: &RestrictionStatus) -> Landlocked {
        match status.landlock {
            LandlockStatus::Available { effective_abi, .. } => Landlocked {
                abi: effective_abi.to_string(),
                no_new_privs: status.no_new_privs,
                filesystem: status.ruleset != RulesetStatus::NotEnforced
                    && effective_abi >= ABI::V3,
                network: effective_abi >= ABI::V4,
                scopes: effective_abi >= ABI::V6,
            },
            _ => Landlocked {
                abi: "unavailable".to_string(),
                no_new_privs: status.no_new_privs,
                filesystem: false,
                network: false,
                scopes: false,
            },
        }
    }

    /// Sets one limit, soft and hard to the same value, never above the inherited hard limit.
    fn set_limit(limit: super::Limit, wanted: u64) -> Result<(), String> {
        use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
        let resource = match limit {
            super::Limit::AddressSpace => Resource::As,
            super::Limit::CpuSeconds => Resource::Cpu,
            super::Limit::FileSize => Resource::Fsize,
            super::Limit::OpenFiles => Resource::Nofile,
            super::Limit::CoreDump => Resource::Core,
            super::Limit::Processes => Resource::Nproc,
        };
        let value = super::clamp_limit(wanted, getrlimit(resource).maximum);
        setrlimit(
            resource,
            Rlimit {
                current: Some(value),
                maximum: Some(value),
            },
        )
        .map_err(|e| format!("setrlimit {limit:?}: {e}"))
    }

    pub(super) fn access_flags(access: Access, is_file: bool) -> BitFlags<AccessFs> {
        let read = AccessFs::from_read(ABI_ASKED);
        let flags = match access {
            Access::ReadExecute => read,
            Access::Read => read & !AccessFs::Execute,
            Access::ReadWrite => AccessFs::from_all(ABI_ASKED) & !AccessFs::Execute,
        };
        if is_file {
            flags & AccessFs::from_file(ABI_ASKED)
        } else {
            flags
        }
    }

    /// Handles every filesystem right, both TCP rights and the abstract socket and signal scopes,
    /// so each right not granted by a rule is denied, then restricts the calling thread (with
    /// `no_new_privs`). A library directory or the loader cache missing on this machine is
    /// skipped; any other missing path is an error.
    fn landlock(rules: &[(PathBuf, Access)]) -> Result<RestrictionStatus, String> {
        let error = |e: landlock::RulesetError| format!("landlock: {e}");
        let mut created = Ruleset::default()
            .handle_access(AccessFs::from_all(ABI_ASKED))
            .and_then(|r| r.handle_access(AccessNet::from_all(ABI_ASKED)))
            .and_then(|r| r.scope(Scope::AbstractUnixSocket | Scope::Signal))
            .and_then(|r| r.create())
            .map_err(error)?;
        for (path, access) in rules {
            let optional = SYSTEM_DIRS.iter().any(|d| path.as_os_str() == *d)
                || path.as_os_str() == LOADER_CACHE;
            let meta = match std::fs::metadata(path) {
                Ok(meta) => meta,
                Err(_) if optional => continue,
                Err(e) => return Err(format!("landlock path {}: {e}", path.display())),
            };
            let fd =
                PathFd::new(path).map_err(|e| format!("landlock path {}: {e}", path.display()))?;
            created = created
                .add_rule(PathBeneath::new(fd, access_flags(*access, meta.is_file())))
                .map_err(error)?;
        }
        created.restrict_self().map_err(error)
    }

    pub(super) fn host() -> Result<(Arch, TargetArch), String> {
        let arch = super::host_arch().ok_or("seccomp: this architecture has no tables")?;
        let target = TargetArch::try_from(std::env::consts::ARCH)
            .map_err(|e| format!("seccomp arch: {e}"))?;
        Ok((arch, target))
    }

    fn condition(check: &ArgCheck) -> Result<SeccompCondition, String> {
        let (arg, op, value, wide) = match *check {
            ArgCheck::Masked {
                arg,
                mask,
                value,
                wide,
            } => (arg, SeccompCmpOp::MaskedEq(mask), value, wide),
            ArgCheck::Equals { arg, value, wide } => (arg, SeccompCmpOp::Eq, value, wide),
        };
        let len = if wide {
            SeccompCmpArgLen::Qword
        } else {
            SeccompCmpArgLen::Dword
        };
        SeccompCondition::new(arg, len, op, value).map_err(|e| format!("seccomp condition: {e}"))
    }

    /// The allow list with its argument rules: allowed calls pass, everything else fails with
    /// `EPERM`, or in log mode is logged and passes.
    pub(super) fn allow_program(
        kind: Kind,
        arch: Arch,
        target: TargetArch,
        pid: u32,
        log: bool,
    ) -> Result<BpfProgram, String> {
        let mut rules: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
        for name in super::allow_list(kind, arch) {
            let nr = arch
                .number(name)
                .ok_or_else(|| format!("seccomp: no number for {name}"))?;
            rules.insert(nr, Vec::new());
        }
        for (name, alternatives) in super::arg_rules(kind, arch, pid) {
            let nr = arch
                .number(name)
                .ok_or_else(|| format!("seccomp: no number for {name}"))?;
            let mut list = Vec::new();
            for checks in alternatives {
                let conditions = checks
                    .iter()
                    .map(condition)
                    .collect::<Result<Vec<_>, _>>()?;
                list.push(SeccompRule::new(conditions).map_err(|e| format!("seccomp rule: {e}"))?);
            }
            rules.insert(nr, list);
        }
        let errno = u32::try_from(libc::EPERM).map_err(|e| format!("seccomp errno: {e}"))?;
        let mismatch = if log {
            SeccompAction::Log
        } else {
            SeccompAction::Errno(errno)
        };
        compile(rules, mismatch, SeccompAction::Allow, target)
    }

    /// One filter that applies `action` to each named call and allows the rest.
    pub(super) fn named_program(
        names: &[&str],
        action: SeccompAction,
        arch: Arch,
        target: TargetArch,
    ) -> Result<BpfProgram, String> {
        let mut rules = BTreeMap::new();
        for name in names {
            let nr = arch
                .number(name)
                .ok_or_else(|| format!("seccomp: no number for {name}"))?;
            rules.insert(nr, Vec::new());
        }
        compile(rules, SeccompAction::Allow, action, target)
    }

    fn compile(
        rules: BTreeMap<i64, Vec<SeccompRule>>,
        mismatch: SeccompAction,
        matched: SeccompAction,
        target: TargetArch,
    ) -> Result<BpfProgram, String> {
        let filter = SeccompFilter::new(rules, mismatch, matched, target)
            .map_err(|e| format!("seccomp filter: {e}"))?;
        BpfProgram::try_from(filter).map_err(|e| format!("seccomp compile: {e}"))
    }

    /// Loads, on every thread: the architecture and x32 guard, the killing calls, for the launcher
    /// the `ENOSYS` answers, and last the allow list, so loading the others is still allowed.
    fn load_filters(spec: &SandboxSpec) -> Result<(), String> {
        let (arch, target) = host()?;
        let kind = super::kind(spec);
        let guard: BpfProgram = super::guard_program(arch.audit())
            .into_iter()
            .map(|(code, jt, jf, k)| sock_filter { code, jt, jf, k })
            .collect();
        let mut programs = vec![
            guard,
            named_program(super::KILL, SeccompAction::KillProcess, arch, target)?,
        ];
        if kind == Kind::Launcher {
            let enosys = u32::try_from(libc::ENOSYS).map_err(|e| format!("seccomp errno: {e}"))?;
            programs.push(named_program(
                super::ENOSYS_LAUNCHER,
                SeccompAction::Errno(enosys),
                arch,
                target,
            )?);
        }
        programs.push(allow_program(
            kind,
            arch,
            target,
            std::process::id(),
            spec.log_denied,
        )?);
        for program in &programs {
            seccompiler::apply_filter_all_threads(program).map_err(|e| format!("seccomp: {e}"))?;
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The libc crate's number of a call on this architecture, None where it has none.
        fn libc_number(name: &str) -> Option<i64> {
            let nr = match name {
                "accept" => libc::SYS_accept,
                "accept4" => libc::SYS_accept4,
                #[cfg(target_arch = "x86_64")]
                "access" => libc::SYS_access,
                "add_key" => libc::SYS_add_key,
                #[cfg(target_arch = "x86_64")]
                "arch_prctl" => libc::SYS_arch_prctl,
                "bind" => libc::SYS_bind,
                "bpf" => libc::SYS_bpf,
                "brk" => libc::SYS_brk,
                "chroot" => libc::SYS_chroot,
                "clock_getres" => libc::SYS_clock_getres,
                "clock_gettime" => libc::SYS_clock_gettime,
                "clock_nanosleep" => libc::SYS_clock_nanosleep,
                "clone" => libc::SYS_clone,
                "clone3" => libc::SYS_clone3,
                "close" => libc::SYS_close,
                "connect" => libc::SYS_connect,
                "delete_module" => libc::SYS_delete_module,
                "dup" => libc::SYS_dup,
                #[cfg(target_arch = "x86_64")]
                "dup2" => libc::SYS_dup2,
                "dup3" => libc::SYS_dup3,
                "execve" => libc::SYS_execve,
                "execveat" => libc::SYS_execveat,
                "exit" => libc::SYS_exit,
                "exit_group" => libc::SYS_exit_group,
                "faccessat" => libc::SYS_faccessat,
                "faccessat2" => libc::SYS_faccessat2,
                "fcntl" => libc::SYS_fcntl,
                "fdatasync" => libc::SYS_fdatasync,
                "finit_module" => libc::SYS_finit_module,
                #[cfg(target_arch = "x86_64")]
                "fork" => libc::SYS_fork,
                "fstat" => libc::SYS_fstat,
                "fsync" => libc::SYS_fsync,
                "ftruncate" => libc::SYS_ftruncate,
                "futex" => libc::SYS_futex,
                "getcwd" => libc::SYS_getcwd,
                "getdents64" => libc::SYS_getdents64,
                "getegid" => libc::SYS_getegid,
                "geteuid" => libc::SYS_geteuid,
                "getgid" => libc::SYS_getgid,
                "getpid" => libc::SYS_getpid,
                "getppid" => libc::SYS_getppid,
                "getrandom" => libc::SYS_getrandom,
                #[cfg(target_arch = "x86_64")]
                "getrlimit" => libc::SYS_getrlimit,
                "getrusage" => libc::SYS_getrusage,
                "gettid" => libc::SYS_gettid,
                "gettimeofday" => libc::SYS_gettimeofday,
                "getuid" => libc::SYS_getuid,
                "init_module" => libc::SYS_init_module,
                "io_uring_enter" => libc::SYS_io_uring_enter,
                "io_uring_register" => libc::SYS_io_uring_register,
                "io_uring_setup" => libc::SYS_io_uring_setup,
                "ioctl" => libc::SYS_ioctl,
                "kexec_load" => libc::SYS_kexec_load,
                "keyctl" => libc::SYS_keyctl,
                "kill" => libc::SYS_kill,
                "listen" => libc::SYS_listen,
                "lseek" => libc::SYS_lseek,
                #[cfg(target_arch = "x86_64")]
                "lstat" => libc::SYS_lstat,
                "madvise" => libc::SYS_madvise,
                "memfd_create" => libc::SYS_memfd_create,
                #[cfg(target_arch = "x86_64")]
                "mkdir" => libc::SYS_mkdir,
                "mkdirat" => libc::SYS_mkdirat,
                "mmap" => libc::SYS_mmap,
                "mount" => libc::SYS_mount,
                "mprotect" => libc::SYS_mprotect,
                "mremap" => libc::SYS_mremap,
                "munmap" => libc::SYS_munmap,
                "nanosleep" => libc::SYS_nanosleep,
                "newfstatat" => libc::SYS_newfstatat,
                #[cfg(target_arch = "x86_64")]
                "open" => libc::SYS_open,
                "open_by_handle_at" => libc::SYS_open_by_handle_at,
                "openat" => libc::SYS_openat,
                "perf_event_open" => libc::SYS_perf_event_open,
                "pidfd_send_signal" => libc::SYS_pidfd_send_signal,
                "pivot_root" => libc::SYS_pivot_root,
                #[cfg(target_arch = "x86_64")]
                "poll" => libc::SYS_poll,
                "ppoll" => libc::SYS_ppoll,
                "prctl" => libc::SYS_prctl,
                "pread64" => libc::SYS_pread64,
                "prlimit64" => libc::SYS_prlimit64,
                "process_vm_readv" => libc::SYS_process_vm_readv,
                "process_vm_writev" => libc::SYS_process_vm_writev,
                "ptrace" => libc::SYS_ptrace,
                "pwrite64" => libc::SYS_pwrite64,
                "read" => libc::SYS_read,
                #[cfg(target_arch = "x86_64")]
                "readlink" => libc::SYS_readlink,
                "readlinkat" => libc::SYS_readlinkat,
                "readv" => libc::SYS_readv,
                #[cfg(target_arch = "x86_64")]
                "rename" => libc::SYS_rename,
                #[cfg(target_arch = "x86_64")]
                "renameat" => libc::SYS_renameat,
                "renameat2" => libc::SYS_renameat2,
                "request_key" => libc::SYS_request_key,
                "restart_syscall" => libc::SYS_restart_syscall,
                "rseq" => libc::SYS_rseq,
                "rt_sigaction" => libc::SYS_rt_sigaction,
                "rt_sigprocmask" => libc::SYS_rt_sigprocmask,
                "rt_sigreturn" => libc::SYS_rt_sigreturn,
                "sched_getaffinity" => libc::SYS_sched_getaffinity,
                "sched_yield" => libc::SYS_sched_yield,
                "set_robust_list" => libc::SYS_set_robust_list,
                "set_tid_address" => libc::SYS_set_tid_address,
                "setns" => libc::SYS_setns,
                #[cfg(target_arch = "x86_64")]
                "setrlimit" => libc::SYS_setrlimit,
                "sigaltstack" => libc::SYS_sigaltstack,
                "socket" => libc::SYS_socket,
                "socketpair" => libc::SYS_socketpair,
                #[cfg(target_arch = "x86_64")]
                "stat" => libc::SYS_stat,
                "statx" => libc::SYS_statx,
                "sysinfo" => libc::SYS_sysinfo,
                "tgkill" => libc::SYS_tgkill,
                #[cfg(target_arch = "x86_64")]
                "time" => libc::SYS_time,
                "umount2" => libc::SYS_umount2,
                "uname" => libc::SYS_uname,
                #[cfg(target_arch = "x86_64")]
                "unlink" => libc::SYS_unlink,
                "unlinkat" => libc::SYS_unlinkat,
                "unshare" => libc::SYS_unshare,
                "userfaultfd" => libc::SYS_userfaultfd,
                #[cfg(target_arch = "x86_64")]
                "vfork" => libc::SYS_vfork,
                "write" => libc::SYS_write,
                "writev" => libc::SYS_writev,
                _ => return None,
            };
            Some(nr)
        }

        /// Every entry of the host's table matches the libc crate's number; the only entries libc
        /// lacks are the three arm64 calls marked in the table.
        #[test]
        fn host_table_matches_libc() {
            let (arch, _) = host().unwrap();
            assert!(arch.table().len() > 100);
            for (name, nr) in arch.table() {
                match libc_number(name) {
                    Some(libc_nr) => assert_eq!(*nr, libc_nr, "{name}"),
                    None => assert!(
                        arch == Arch::Aarch64
                            && ["renameat", "getrlimit", "setrlimit"].contains(name),
                        "libc has no number for {name}"
                    ),
                }
            }
        }

        #[test]
        fn every_filter_compiles_here() {
            let (arch, target) = host().unwrap();
            for kind in [Kind::Worker, Kind::Launcher] {
                for log in [false, true] {
                    assert!(allow_program(kind, arch, target, 4242, log).unwrap().len() > 10);
                }
            }
            assert!(
                named_program(super::super::KILL, SeccompAction::KillProcess, arch, target).is_ok()
            );
        }

        #[test]
        fn access_flags_grant_execute_only_where_asked() {
            for is_file in [false, true] {
                assert!(!access_flags(Access::Read, is_file).contains(AccessFs::Execute));
                assert!(!access_flags(Access::ReadWrite, is_file).contains(AccessFs::Execute));
                assert!(access_flags(Access::ReadExecute, is_file).contains(AccessFs::Execute));
                assert!(access_flags(Access::ReadWrite, is_file).contains(AccessFs::WriteFile));
                assert!(!access_flags(Access::Read, is_file).contains(AccessFs::WriteFile));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn spec(no_new_processes: bool) -> SandboxSpec {
        SandboxSpec {
            read_dirs: vec![PathBuf::from("/work/7/in")],
            write_dir: PathBuf::from("/work/7/out"),
            exec: PathBuf::from("/usr/bin/ffmpeg"),
            memory_bytes: 512 << 20,
            cpu_seconds: 20,
            file_bytes: 64 << 20,
            open_files: 32,
            no_new_processes,
            allow_weak: false,
            log_denied: false,
        }
    }

    fn shown(rules: &[(PathBuf, Access)]) -> Vec<(&str, Access)> {
        rules
            .iter()
            .map(|(p, a)| (p.to_str().unwrap(), *a))
            .collect()
    }

    #[test]
    fn path_rules_of_the_self_confined_worker() {
        let rules = path_rules(&spec(true), &[]);
        assert_eq!(
            shown(&rules),
            [
                ("/work/7/in", Access::Read),
                ("/work/7/out", Access::ReadWrite)
            ]
        );
    }

    #[test]
    fn path_rules_of_the_launcher() {
        let exes = [
            PathBuf::from("/usr/bin/ffmpeg"),
            PathBuf::from("/lib64/ld-linux-x86-64.so.2"),
        ];
        let rules = path_rules(&spec(false), &exes);
        assert_eq!(
            shown(&rules),
            [
                ("/usr", Access::Read),
                ("/lib", Access::Read),
                ("/lib64", Access::Read),
                ("/etc/ld.so.cache", Access::Read),
                ("/usr/bin/ffmpeg", Access::ReadExecute),
                ("/lib64/ld-linux-x86-64.so.2", Access::ReadExecute),
                ("/work/7/in", Access::Read),
                ("/work/7/out", Access::ReadWrite),
            ]
        );
        assert_eq!(
            rules
                .iter()
                .filter(|(_, a)| *a == Access::ReadExecute)
                .count(),
            2
        );
        for denied in [
            "/work/7",
            "/var/lib/snd",
            "/var/lib/snd/blob_key.secret",
            "/etc/snd",
            "/run/postgresql",
            "/etc/passwd",
        ] {
            assert!(
                !rules.iter().any(|(p, _)| Path::new(denied).starts_with(p)),
                "{denied}"
            );
        }
    }

    const ARCHES: [Arch; 2] = [Arch::X86_64, Arch::Aarch64];

    /// Both tables, as data on every host: every call a filter names has a number on each
    /// architecture, except the calls declared x86_64 only, which aarch64 indeed lacks.
    #[test]
    fn every_denied_syscall_has_a_number_here() {
        for arch in ARCHES {
            for kind in [Kind::Worker, Kind::Launcher] {
                for name in allow_list(kind, arch) {
                    assert!(arch.number(name).is_some(), "{arch:?} {kind:?} {name}");
                }
                for (name, _) in arg_rules(kind, arch, 1) {
                    assert!(arch.number(name).is_some(), "{arch:?} {name}");
                }
            }
            for name in KILL.iter().chain(ENOSYS_LAUNCHER) {
                assert!(arch.number(name).is_some(), "{arch:?} {name}");
            }
        }
        for name in ALLOW_COMMON_X86_64_ONLY
            .iter()
            .chain(ALLOW_LAUNCHER_X86_64_ONLY)
        {
            assert!(Arch::X86_64.number(name).is_some(), "{name}");
            assert_eq!(Arch::Aarch64.number(name), None, "{name}");
        }
        for name in ["fork", "vfork", "open", "poll"] {
            assert_eq!(Arch::Aarch64.number(name), None, "aarch64 has no {name}");
        }
        for (name, nr) in [
            ("renameat", 38),
            ("getrlimit", 163),
            ("setrlimit", 164),
            ("prctl", 167),
        ] {
            assert_eq!(Arch::Aarch64.number(name), Some(nr), "arm64 has {name}");
        }
        // Sizes, so an emptied list fails here.
        assert_eq!((ALLOW_COMMON.len(), ALLOW_LAUNCHER.len()), (38, 33));
        assert_eq!(
            (
                ALLOW_COMMON_X86_64_ONLY.len(),
                ALLOW_LAUNCHER_X86_64_ONLY.len(),
                KILL.len()
            ),
            (2, 10, 23)
        );
        assert_eq!(
            (Arch::X86_64.table().len(), Arch::Aarch64.table().len()),
            (120, 106)
        );
        for arch in ARCHES {
            let mut numbers: Vec<i64> = arch.table().iter().map(|(_, nr)| *nr).collect();
            numbers.sort_unstable();
            numbers.dedup();
            assert_eq!(
                numbers.len(),
                arch.table().len(),
                "{arch:?}: a number listed twice"
            );
        }
    }

    /// No call is both allowed and killing, the hostile calls ADR-59 names are killed, and the
    /// calls the review found open are no longer allowed.
    #[test]
    fn allow_lists_table() {
        for arch in ARCHES {
            for kind in [Kind::Worker, Kind::Launcher] {
                let allowed = allow_list(kind, arch);
                for name in KILL {
                    assert!(!allowed.contains(name), "{name} both allowed and killed");
                }
                for open in [
                    "socket",
                    "connect",
                    "unshare",
                    "setns",
                    "userfaultfd",
                    "bpf",
                    "keyctl",
                    "perf_event_open",
                    "process_vm_readv",
                    "memfd_create",
                    "pidfd_send_signal",
                    "setrlimit",
                    "fork",
                    "vfork",
                    "execveat",
                    "io_uring_setup",
                ] {
                    assert!(!allowed.contains(&open), "{arch:?} {kind:?} allows {open}");
                }
            }
            let worker = allow_list(Kind::Worker, arch);
            for name in ["clone", "clone3", "execve", "ioctl"] {
                assert!(!worker.contains(&name), "the worker may not {name}");
            }
        }
        for name in [
            "ptrace",
            "bpf",
            "io_uring_setup",
            "io_uring_enter",
            "io_uring_register",
            "unshare",
            "setns",
        ] {
            assert!(KILL.contains(&name), "{name}");
        }
        assert_eq!(
            allow_list(Kind::Worker, Arch::X86_64).len(),
            ALLOW_COMMON.len() + 2
        );
        assert_eq!(
            allow_list(Kind::Worker, Arch::Aarch64).len(),
            ALLOW_COMMON.len()
        );
    }

    #[test]
    fn arg_rules_table() {
        let worker = arg_rules(Kind::Worker, Arch::X86_64, 77);
        let names: Vec<&str> = worker.iter().map(|(n, _)| *n).collect();
        assert_eq!(
            names,
            [
                "kill",
                "tgkill",
                "prlimit64",
                "fcntl",
                "madvise",
                "openat",
                "mmap",
                "mprotect"
            ]
        );
        assert_eq!(
            worker[0].1,
            vec![vec![ArgCheck::Equals {
                arg: 0,
                value: 77,
                wide: false
            }]]
        );
        assert_eq!(
            worker[2].1.len(),
            2,
            "prlimit64 on pid 0 or the own pid, reading only"
        );
        // fcntl: four commands whole, F_SETFL only without O_ASYNC; F_SETOWN (8), F_SETSIG (10),
        // F_SETLEASE (1024), F_NOTIFY (1026) and F_SETOWN_EX (15) are in no rule.
        let fcntl = &worker[3].1;
        assert_eq!(fcntl.len(), 5);
        assert_eq!(
            fcntl[4],
            vec![
                ArgCheck::Equals {
                    arg: 1,
                    value: 4,
                    wide: false
                },
                ArgCheck::Masked {
                    arg: 2,
                    mask: 0x2000,
                    value: 0,
                    wide: false
                }
            ]
        );
        for refused in [8, 10, 15, 1024, 1026, 1031] {
            assert!(
                !fcntl.iter().any(|r| r.contains(&ArgCheck::Equals {
                    arg: 1,
                    value: refused,
                    wide: false
                })),
                "{refused}"
            );
        }
        assert_eq!(worker[4].1.len(), 8, "madvise advice");
        assert!(
            !worker[4].1.iter().any(|r| r.contains(&ArgCheck::Equals {
                arg: 2,
                value: 100,
                wide: false
            })),
            "MADV_HWPOISON"
        );
        assert_eq!(
            worker[5].1,
            vec![vec![ArgCheck::Masked {
                arg: 2,
                mask: 0x40_0000,
                value: 0,
                wide: false
            }]],
            "no O_TMPFILE"
        );
        assert_eq!(
            worker[6].1,
            vec![vec![ArgCheck::Masked {
                arg: 2,
                mask: 4,
                value: 0,
                wide: false
            }]],
            "no executable memory for the worker"
        );
        let launcher = arg_rules(Kind::Launcher, Arch::X86_64, 77);
        let names: Vec<&str> = launcher.iter().map(|(n, _)| *n).collect();
        assert_eq!(
            names,
            [
                "kill",
                "tgkill",
                "prlimit64",
                "fcntl",
                "madvise",
                "openat",
                "clone",
                "ioctl",
                "prctl",
                "open"
            ]
        );
        assert_eq!(
            launcher[6].1,
            vec![vec![ArgCheck::Masked {
                arg: 0,
                mask: 0x1_0000,
                value: 0x1_0000,
                wide: true
            }]],
            "clone only with CLONE_THREAD"
        );
        assert_eq!(launcher[7].1.len(), 5, "ioctl requests");
        assert_eq!(
            launcher[8].1,
            vec![
                vec![ArgCheck::Equals {
                    arg: 0,
                    value: 15,
                    wide: false
                }],
                vec![ArgCheck::Equals {
                    arg: 0,
                    value: 16,
                    wide: false
                }]
            ]
        );
        let arm: Vec<&str> = arg_rules(Kind::Launcher, Arch::Aarch64, 77)
            .iter()
            .map(|(n, _)| *n)
            .collect();
        assert!(!arm.contains(&"open"), "aarch64 has no open");
        let worker_names: Vec<&str> = worker.iter().map(|(n, _)| *n).collect();
        for name in ["ioctl", "prctl", "clone"] {
            assert!(
                !worker_names.contains(&name)
                    && !allow_list(Kind::Worker, Arch::X86_64).contains(&name),
                "the worker may not {name}"
            );
        }
    }

    fn tree(label: &str) -> crate::scratch::TempDir {
        let root = crate::scratch::TempDir::new(&format!("tree-{label}"));
        std::fs::create_dir_all(root.join("360")).unwrap();
        std::fs::write(root.join("360").join("seg_00000.m4s"), b"segment").unwrap();
        root
    }

    /// N5: every component of a child written path is checked, not only the last one.
    #[test]
    fn child_output_opened_component_by_component() {
        let root = tree("ok");
        assert!(open_child_output(&root, Path::new("360/seg_00000.m4s")).is_ok());
        for bad in ["../x", "/etc/passwd", "360/../360/seg_00000.m4s", ""] {
            assert!(open_child_output(&root, Path::new(bad)).is_err(), "{bad:?}");
        }
        assert!(
            open_child_output(&root, Path::new("360")).is_err(),
            "a directory is not a file"
        );
        std::fs::write(root.join("file"), b"x").unwrap();
        assert!(
            open_child_output(&root, Path::new("file/seg")).is_err(),
            "a file is not a folder"
        );
        std::fs::File::create(root.join("huge"))
            .unwrap()
            .set_len(MAX_CHILD_FILE_BYTES + 1)
            .unwrap();
        assert!(open_child_output(&root, Path::new("huge")).is_err());
        let outside = tree("outside");
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(root.join("480"))
                .arg(outside.join("360"))
                .output()
                .unwrap();
            assert!(made.status.success());
            assert!(
                open_child_output(&root, Path::new("480/seg_00000.m4s")).is_err(),
                "a junction in the middle"
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.join("360"), root.join("480")).unwrap();
            assert!(
                open_child_output(&root, Path::new("480/seg_00000.m4s")).is_err(),
                "a link in the middle"
            );
        }
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&outside).unwrap();
    }

    #[test]
    fn guard_program_golden() {
        assert_eq!(
            guard_program(Arch::X86_64.audit()),
            vec![
                (0x20, 0, 0, 4),
                (0x15, 1, 0, 0xC000_003E),
                (0x06, 0, 0, 0x8000_0000),
                (0x20, 0, 0, 0),
                (0x35, 0, 1, 0x4000_0000),
                (0x06, 0, 0, 0x8000_0000),
                (0x06, 0, 0, 0x7FFF_0000),
            ]
        );
        assert_eq!(Arch::Aarch64.audit(), 0xC000_00B7);
    }

    /// Runs the guard program over a call: the returned action.
    fn run_guard(program: &[Insn], arch: u32, nr: u32) -> u32 {
        let mut acc = 0u32;
        let mut pc = 0usize;
        loop {
            let (code, jt, jf, k) = program[pc];
            match code {
                0x20 => acc = if k == 4 { arch } else { nr },
                0x15 => pc += usize::from(if acc == k { jt } else { jf }),
                0x35 => pc += usize::from(if acc >= k { jt } else { jf }),
                0x06 => return k,
                _ => panic!("unexpected code {code:#x}"),
            }
            pc += 1;
        }
    }

    #[test]
    fn guard_kills_x32_and_other_architectures() {
        let program = guard_program(Arch::X86_64.audit());
        assert_eq!(run_guard(&program, 0xC000_003E, 0), 0x7FFF_0000);
        assert_eq!(run_guard(&program, 0xC000_003E, 435), 0x7FFF_0000);
        assert_eq!(run_guard(&program, 0xC000_003E, 0x4000_0000), 0x8000_0000);
        assert_eq!(
            run_guard(&program, 0xC000_003E, 0x4000_0029),
            0x8000_0000,
            "x32 socket"
        );
        assert_eq!(run_guard(&program, 0x4000_0003, 0), 0x8000_0000, "i386");
    }

    #[test]
    fn rlimits_table() {
        assert_eq!(
            rlimits(&spec(true)),
            vec![
                (Limit::AddressSpace, 512 << 20),
                (Limit::CpuSeconds, 20),
                (Limit::FileSize, 64 << 20),
                (Limit::OpenFiles, 32),
                (Limit::CoreDump, 0),
                (Limit::Processes, 0),
            ]
        );
        assert!(
            !rlimits(&spec(false))
                .iter()
                .any(|(l, _)| *l == Limit::Processes)
        );
    }

    #[test]
    fn limits_never_ask_above_the_inherited_hard_limit() {
        assert_eq!(clamp_limit(5, Some(10)), 5);
        assert_eq!(clamp_limit(20, Some(10)), 10);
        assert_eq!(clamp_limit(5, None), 5);
        assert_eq!(clamp_limit(0, Some(0)), 0);
    }

    #[test]
    fn level_needs_every_layer() {
        assert_eq!(level_from(true, true, true, true), SandboxLevel::Full);
        for i in 0..4 {
            let mut layers = [true; 4];
            layers[i] = false;
            let [l, n, f, s] = layers;
            assert_eq!(level_from(l, n, f, s), SandboxLevel::Weak, "{layers:?}");
        }
    }

    #[test]
    fn log_mode_only_with_the_weak_sandbox_allowed() {
        assert!(log_denied_wanted(true, Some(OsStr::new("1"))));
        assert!(!log_denied_wanted(false, Some(OsStr::new("1"))));
        assert!(!log_denied_wanted(true, Some(OsStr::new("0"))));
        assert!(!log_denied_wanted(true, None));
        let mut s = spec(true);
        s.log_denied = true;
        assert!(
            parse_launcher_args(&launcher_args(&s, None))
                .unwrap_err()
                .contains("--allow-weak")
        );
        s.allow_weak = true;
        assert_eq!(
            parse_launcher_args(&launcher_args(&s, None)).unwrap().0,
            SandboxSpec {
                exec: PathBuf::new(),
                ..s
            }
        );
    }

    #[test]
    fn launcher_args_table() {
        let mut s = spec(true);
        s.allow_weak = true;
        let args: Vec<String> = launcher_args(&s, Some(Path::new("/usr/bin/ffmpeg")))
            .iter()
            .map(|a| a.to_str().unwrap().to_string())
            .collect();
        assert_eq!(
            args,
            [
                "--read",
                "/work/7/in",
                "--write",
                "/work/7/out",
                "--memory",
                "536870912",
                "--cpu",
                "20",
                "--fsize",
                "67108864",
                "--nofile",
                "32",
                "--no-new-processes",
                "--allow-weak",
                "--",
                "/usr/bin/ffmpeg"
            ]
        );
    }

    #[test]
    fn launcher_args_round_trip_with_program_arguments() {
        let mut args = launcher_args(&spec(false), Some(Path::new("/usr/bin/ffmpeg")));
        args.extend(["-i".into(), "--read".into()]);
        let (parsed, launch) = parse_launcher_args(&args).unwrap();
        assert_eq!(parsed, spec(false));
        assert_eq!(
            launch,
            Some((
                PathBuf::from("/usr/bin/ffmpeg"),
                vec!["-i".into(), "--read".into()]
            ))
        );
        let (parsed, launch) = parse_launcher_args(&launcher_args(&spec(true), None)).unwrap();
        assert_eq!(
            parsed,
            SandboxSpec {
                exec: PathBuf::new(),
                ..spec(true)
            }
        );
        assert_eq!(launch, None);
    }

    #[test]
    fn parse_refuses_incomplete_or_unknown() {
        let full: Vec<OsString> = launcher_args(&spec(true), None);
        for cut in 0..full.len() {
            if full[cut] == "--no-new-processes" {
                continue;
            }
            let mut partial = full.clone();
            partial.remove(cut);
            assert!(
                parse_launcher_args(&partial).is_err(),
                "without argument {cut}"
            );
        }
        let mut unknown = full.clone();
        unknown.push("--network".into());
        assert!(parse_launcher_args(&unknown).is_err());
        let mut no_program = full;
        no_program.push("--".into());
        assert!(parse_launcher_args(&no_program).is_err());
    }

    #[test]
    fn probe_output_parsed() {
        assert_eq!(parse_probe(b"full landlock V6\n").level, SandboxLevel::Full);
        assert_eq!(
            parse_probe(b"weak resource limits not applied\n").detail,
            "resource limits not applied"
        );
        assert_eq!(parse_probe(b"running 0 tests\n").level, SandboxLevel::Weak);
        assert_eq!(parse_probe(b"").level, SandboxLevel::Weak);
    }

    /// A minimal 64 bit ELF header with one `PT_LOAD` and one `PT_INTERP` program header.
    fn elf(interp: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; 0x40 + 2 * 56];
        b[..6].copy_from_slice(b"\x7fELF\x02\x01");
        b[0x20..0x28].copy_from_slice(&0x40u64.to_le_bytes());
        b[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
        b[0x38..0x3a].copy_from_slice(&2u16.to_le_bytes());
        b[0x40..0x44].copy_from_slice(&1u32.to_le_bytes());
        let ph = 0x40 + 56;
        b[ph..ph + 4].copy_from_slice(&3u32.to_le_bytes());
        let offset = b.len() as u64;
        b[ph + 8..ph + 16].copy_from_slice(&offset.to_le_bytes());
        b[ph + 32..ph + 40].copy_from_slice(&(interp.len() as u64).to_le_bytes());
        b.extend_from_slice(interp);
        b
    }

    #[test]
    fn elf_interpreter_read_from_the_header() {
        assert_eq!(
            elf_interpreter(&elf(b"/lib64/ld-linux-x86-64.so.2\0")),
            Some(PathBuf::from("/lib64/ld-linux-x86-64.so.2"))
        );
        assert_eq!(elf_interpreter(&elf(b"relative\0")), None);
        assert_eq!(elf_interpreter(b"#!/bin/sh\n"), None);
        let whole = elf(b"/lib/ld.so\0");
        assert_eq!(
            elf_interpreter(&whole[..whole.len() - 4]),
            None,
            "cut short"
        );
    }

    proptest! {
        #[test]
        fn elf_interpreter_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = elf_interpreter(&bytes);
            let mut with_magic = b"\x7fELF\x02\x01".to_vec();
            with_magic.extend(&bytes);
            let _ = elf_interpreter(&with_magic);
        }

        #[test]
        fn launcher_args_round_trip(
            dirs in proptest::collection::vec("[a-z/ -]{1,12}", 0..3),
            write in "[a-z/ -]{1,12}",
            limits in proptest::array::uniform4(any::<u64>()),
            flags in proptest::array::uniform3(any::<bool>()),
        ) {
            let s = SandboxSpec {
                read_dirs: dirs.iter().map(PathBuf::from).collect(),
                write_dir: PathBuf::from(&write),
                exec: PathBuf::new(),
                memory_bytes: limits[0],
                cpu_seconds: limits[1],
                file_bytes: limits[2],
                open_files: limits[3],
                no_new_processes: flags[0],
                allow_weak: flags[1] || flags[2],
                log_denied: flags[2],
            };
            let (parsed, launch) = parse_launcher_args(&launcher_args(&s, None)).unwrap();
            prop_assert_eq!(parsed, s);
            prop_assert_eq!(launch, None);
        }
    }

    #[test]
    fn working_dir_is_the_job_directory() {
        assert_eq!(working_dir(&spec(true)), PathBuf::from("/work/7"));
    }

    #[test]
    fn prepare_refuses_missing_paths() {
        assert!(
            prepare(&spec(true))
                .unwrap_err()
                .contains("write directory")
        );
    }

    #[test]
    fn prepared_commands() {
        let root = crate::scratch::TempDir::new("prepare");
        std::fs::create_dir_all(root.join("in")).unwrap();
        std::fs::create_dir_all(root.join("out")).unwrap();
        let exe = std::env::current_exe().unwrap();
        let s = SandboxSpec {
            read_dirs: vec![root.join("in")],
            write_dir: root.join("out"),
            exec: exe.clone(),
            allow_weak: true,
            ..spec(true)
        };
        let prepared = prepare(&s).unwrap();
        let cmd = command(&prepared, &exe);
        assert_eq!(cmd.as_std().get_current_dir(), Some(&*root));
        let envs: Vec<(&OsStr, Option<&OsStr>)> = cmd.as_std().get_envs().collect();
        assert_eq!(
            envs,
            [(OsStr::new("MALLOC_ARENA_MAX"), Some(OsStr::new("2")))],
            "the environment is cleared but for the arena limit"
        );
        let args: Vec<&OsStr> = cmd.as_std().get_args().collect();
        if cfg!(target_os = "linux") {
            assert_eq!(args.first(), Some(&OsStr::new(CONFINE)));
            assert_eq!(args.last(), Some(&exe.as_os_str()));
        } else {
            assert!(args.is_empty(), "no launcher on this target");
            assert!(
                prepare(&SandboxSpec {
                    allow_weak: false,
                    ..s.clone()
                })
                .unwrap_err()
                .contains("weak")
            );
        }
        let worker = self_confined_command(&prepared, &exe, "media-worker");
        let args: Vec<OsString> = worker
            .as_std()
            .get_args()
            .map(OsStr::to_os_string)
            .collect();
        assert_eq!(
            args.first().map(OsString::as_os_str),
            Some(OsStr::new("media-worker"))
        );
        assert_eq!(
            parse_launcher_args(&args[1..]).unwrap().0,
            SandboxSpec {
                exec: PathBuf::new(),
                ..s
            }
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn other_targets_report_weak_and_cannot_launch() {
        assert_eq!(level(true), SandboxLevel::Weak);
        assert_eq!(confine_self(&spec(true)).unwrap().level, SandboxLevel::Weak);
        assert_eq!(
            confine_and_exec(&spec(true), Path::new("x"), &[]).kind(),
            std::io::ErrorKind::Unsupported
        );
        assert!(
            confine_from_args(&launcher_args(&spec(true), None))
                .unwrap_err()
                .contains("weak")
        );
    }
}
