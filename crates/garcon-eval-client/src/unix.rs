use super::Process;
use std::{
    io,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
};

pub(crate) fn terminated_by_supervisor(exit: std::process::ExitStatus) -> bool {
    use std::os::unix::process::ExitStatusExt;
    exit.signal() == Some(libc::SIGKILL)
}

pub(crate) fn spawn(path: &Path, dir: &Path, argument: &str) -> io::Result<Process> {
    let mut cmd = Command::new(path);
    cmd.arg(argument)
        .env_clear()
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let parent = std::process::id();
    cmd.env("EVAL_PARENT", parent.to_string());
    // SAFETY: Only async-signal-safe operations and raw kernel calls run before exec.
    unsafe {
        cmd.pre_exec(move || {
            #[cfg(target_os = "linux")]
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
                || libc::getppid() != parent as i32
                || libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, 4u32) != 0
            {
                return Err(io::Error::last_os_error());
            }
            #[cfg(target_os = "macos")]
            for fd in 3..libc::getdtablesize() {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            Ok(())
        });
    }
    attach_pipes(cmd.spawn()?)
}

fn attach_pipes(mut child: std::process::Child) -> io::Result<Process> {
    let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        child.wait()?;
        return Err(io::ErrorKind::BrokenPipe.into());
    };
    Ok(Process {
        input: Box::new(input),
        output: Box::new(output),
        child,
    })
}

const MEMORY_BUDGET: libc::rlim_t = 384 << 20;

#[cfg(target_os = "macos")]
fn address_space_limit(budget: libc::rlim_t) -> io::Result<libc::rlim_t> {
    use std::mem::MaybeUninit;

    let mut task = MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = size_of::<libc::proc_taskinfo>() as i32;
    // SAFETY: The buffer is the exact size of proc_taskinfo and is read only after a complete fill.
    let mapped = unsafe {
        let bytes = libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTASKINFO,
            0,
            task.as_mut_ptr().cast(),
            size,
        );
        if bytes != size {
            return Err(io::Error::last_os_error());
        }
        task.assume_init().pti_virtual_size
    };
    mapped
        .checked_add(budget)
        .ok_or_else(|| io::ErrorKind::InvalidData.into())
}

pub fn confine() -> io::Result<()> {
    confine_with_budget(MEMORY_BUDGET)
}

fn confine_with_budget(budget: libc::rlim_t) -> io::Result<()> {
    let parent = std::env::var("EVAL_PARENT")
        .ok()
        .and_then(|v| v.parse::<i32>().ok())
        .ok_or(io::ErrorKind::InvalidInput)?;
    // SAFETY: getppid has no arguments and the resource limits reference live stack values.
    unsafe {
        if libc::getppid() != parent {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let set_limit = |resource, max| {
            if libc::setrlimit(
                resource,
                &libc::rlimit {
                    rlim_cur: max,
                    rlim_max: max,
                },
            ) != 0
            {
                let error = io::Error::last_os_error();
                return Err(io::Error::new(
                    error.kind(),
                    format!("setrlimit({resource}, {max}): {error}"),
                ));
            }
            Ok(())
        };
        set_limit(libc::RLIMIT_CORE, 0)?;
        set_limit(libc::RLIMIT_CPU, 11)?;
        set_limit(libc::RLIMIT_NOFILE, 3)?;
        set_limit(libc::RLIMIT_NPROC, 0)?;
        #[cfg(target_os = "macos")]
        {
            restrict(parent)?;
            set_limit(libc::RLIMIT_AS, address_space_limit(budget)?)
        }
        #[cfg(not(target_os = "macos"))]
        {
            set_limit(libc::RLIMIT_AS, budget)?;
            restrict(parent)
        }
    }
}

#[cfg(target_os = "macos")]
fn restrict(parent: i32) -> io::Result<()> {
    #[link(name = "sandbox")]
    unsafe extern "C" {
        fn sandbox_init(
            profile: *const libc::c_char,
            flags: u64,
            error: *mut *mut libc::c_char,
        ) -> i32;
    }
    let policy = c"(version 1)(deny default)(allow process-info* (target self))(allow sysctl-read)";
    // SAFETY: The profile is NUL terminated and the optional diagnostic pointer is null.
    if unsafe { sandbox_init(policy.as_ptr(), 0, std::ptr::null_mut()) } != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "sandbox_init failed",
        ));
    }
    let (ready, started) = std::sync::mpsc::sync_channel(0);
    std::thread::Builder::new().spawn(move || {
        if ready.send(()).is_err() {
            return;
        }
        loop {
            // SAFETY: getppid takes no arguments.
            if unsafe { libc::getppid() } != parent {
                std::process::exit(1)
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    })?;
    started
        .recv_timeout(std::time::Duration::from_secs(1))
        .map_err(io::Error::other)
}

#[cfg(target_os = "linux")]
fn restrict(_: i32) -> io::Result<()> {
    use libc::*;
    let arch = if cfg!(target_arch = "x86_64") {
        0xc000003e
    } else if cfg!(target_arch = "aarch64") {
        0xc00000b7
    } else {
        return Err(io::ErrorKind::Unsupported.into());
    };
    let instruction = |code, jt, jf, k| sock_filter { code, jt, jf, k };
    let mut filter = vec![
        instruction(0x20, 0, 0, 4),
        instruction(0x15, 1, 0, arch),
        instruction(6, 0, 0, SECCOMP_RET_KILL_PROCESS),
        instruction(0x20, 0, 0, 0),
    ];
    for syscall in [
        SYS_read,
        SYS_write,
        SYS_readv,
        SYS_writev,
        SYS_close,
        SYS_fstat,
        SYS_lseek,
        SYS_brk,
        SYS_mmap,
        SYS_mprotect,
        SYS_munmap,
        SYS_mremap,
        SYS_madvise,
        SYS_futex,
        SYS_rt_sigaction,
        SYS_rt_sigprocmask,
        SYS_rt_sigreturn,
        SYS_sigaltstack,
        SYS_clock_gettime,
        SYS_gettimeofday,
        SYS_getrandom,
        SYS_getpid,
        SYS_gettid,
        SYS_sched_yield,
        SYS_exit,
        SYS_exit_group,
        SYS_restart_syscall,
        SYS_sched_getaffinity,
    ] {
        filter.push(instruction(0x15, 0, 1, syscall as u32));
        filter.push(instruction(6, 0, 0, SECCOMP_RET_ALLOW));
    }
    filter.push(instruction(6, 0, 0, SECCOMP_RET_ERRNO | EPERM as u32));
    let program = sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_mut_ptr(),
    };
    // SAFETY: The kernel copies the initialized filter before prctl returns.
    unsafe {
        if prctl(PR_SET_DUMPABLE, 0) != 0
            || prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            || prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &program) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn confinement_setup_precedes_the_workload_budget() {
        if std::env::var_os("GARCON_CONFINEMENT_CHILD").is_some() {
            confine_with_budget(64 << 20).unwrap();
            std::process::exit(42);
        }
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "platform::tests::confinement_setup_precedes_the_workload_budget",
            ])
            .env_clear()
            .env("EVAL_PARENT", std::process::id().to_string())
            .env("GARCON_CONFINEMENT_CHILD", "1")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(42), "{output:?}");
    }

    pub(crate) fn assert_missing_either_pipe_reaps_the_child_before_returning() {
        for (input, output) in [
            (Stdio::null(), Stdio::piped()),
            (Stdio::piped(), Stdio::null()),
        ] {
            let child = Command::new("/bin/sleep")
                .arg("10")
                .stdin(input)
                .stdout(output)
                .spawn()
                .unwrap();
            let pid = child.id() as libc::pid_t;
            assert!(matches!(attach_pipes(child), Err(e) if e.kind() == io::ErrorKind::BrokenPipe));
            // SAFETY: The nonblocking query targets only this test child and discards status.
            let result = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
            assert_eq!(result, -1);
            assert_eq!(
                io::Error::last_os_error().raw_os_error(),
                Some(libc::ECHILD)
            );
        }
    }
}
