use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::{sync::Mutex, time::timeout};
use windows_sys::Win32::{
    Foundation::{
        DuplicateHandle, GetHandleInformation, HANDLE_FLAG_INHERIT, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    System::{
        JobObjects::{
            IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            QueryInformationJobObject,
        },
        SystemServices::JOB_OBJECT_QUERY,
        Threading::{
            GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            PROCESS_TERMINATE, THREAD_QUERY_LIMITED_INFORMATION, TerminateProcess,
            WaitForSingleObject,
        },
    },
};

use super::*;
use crate::spawn_failure::JobLaunchError;

static SERIAL: Mutex<()> = Mutex::const_new(());
const LIMIT: Duration = Duration::from_secs(15);
const HELPER: &str =
    "lifecycle::process_group::windows_tests::both_constructors_assign_before_resume";

fn configure(command: &mut Command, root: &Path, role: &str) {
    command
        .args(["--exact", HELPER])
        .env("GARCON_JOB_TEST_ROLE", role)
        .env("GARCON_JOB_TEST_DIR", root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
}

fn command(root: &Path, role: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    configure(&mut command, root, role);
    command
}

fn ready(root: &Path, name: &str, pid: u32) {
    let staging = root.join(format!("{name}.tmp"));
    std::fs::write(&staging, pid.to_string()).unwrap();
    std::fs::rename(staging, root.join(name)).unwrap();
}

async fn wait_for(root: &Path, signal: &str) {
    let path = root.join(signal);
    while !path.exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn helper(role: &str) {
    let root = std::path::PathBuf::from(std::env::var_os("GARCON_JOB_TEST_DIR").unwrap());
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(180));
        std::process::exit(124);
    });
    match role {
        "parent" | "pipe-parent" => {
            let mut command = command(&root, "grandchild");
            if role == "pipe-parent" {
                command.stdout(Stdio::inherit());
            }
            let mut grandchild = command.kill_on_drop(false).spawn().unwrap();
            ready(&root, "leader", std::process::id());
            wait_for(&root, "release-leader").await;
            assert!(grandchild.try_wait().unwrap().is_none());
        }
        "grandchild" | "sibling" => {
            ready(&root, role, std::process::id());
            std::future::pending::<()>().await;
        }
        "marker" => ready(&root, "ran", std::process::id()),
        "owner" => {
            let mut sibling = command(&root, "sibling").spawn().unwrap();
            let mut child = ProcessGroupChild::spawn(command(&root, "parent"))
                .await
                .unwrap();
            wait_for(&root, "kill-inner").await;
            child.start_kill().unwrap();
            child.reap(warn_sweep_failure).await.unwrap();
            assert!(sibling.try_wait().unwrap().is_none());
            wait_for(&root, "release-owner").await;
        }
        _ => panic!("unknown helper role"),
    }
}

struct Observed(OwnedHandle);

impl Observed {
    fn open(pid: u32) -> Self {
        // SAFETY: The OS validates the synthetic fixture PID and returns a new handle on success.
        let raw = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE,
                0,
                pid,
            )
        };
        assert!(!raw.is_null(), "{}", io::Error::last_os_error());
        // SAFETY: The non-null process handle has a single owner.
        Self(unsafe { OwnedHandle::from_raw_handle(raw) })
    }

    async fn announced(root: &Path, name: &str) -> Self {
        timeout(LIMIT, async {
            loop {
                match tokio::fs::read_to_string(root.join(name)).await {
                    Ok(pid) => return Self::open(pid.parse().unwrap()),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        tokio::time::sleep(Duration::from_millis(10)).await
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        })
        .await
        .expect("fixture did not announce its process")
    }

    fn running(&self) -> bool {
        // SAFETY: The handle has synchronization access and remains owned through the zero-time poll.
        match unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) } {
            WAIT_TIMEOUT => true,
            WAIT_OBJECT_0 => false,
            status => panic!("waiting failed: {status}"),
        }
    }

    async fn exited(&self) {
        timeout(LIMIT, async {
            while self.running() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("owned process survived cleanup");
    }

    fn in_job(&self, job: &OwnedHandle) -> bool {
        let mut result = 0;
        // SAFETY: Both handles remain owned and the membership output is writable.
        let success =
            unsafe { IsProcessInJob(self.0.as_raw_handle(), job.as_raw_handle(), &mut result) };
        assert_ne!(success, 0);
        result != 0
    }
}

impl Drop for Observed {
    fn drop(&mut self) {
        if self.running() {
            // SAFETY: The retained fixture handle has terminate and synchronize access through the bounded wait.
            unsafe {
                TerminateProcess(self.0.as_raw_handle(), 1);
                WaitForSingleObject(self.0.as_raw_handle(), 2000);
            }
        }
    }
}

fn restricted(handle: &OwnedHandle, access: u32) -> OwnedHandle {
    let mut result = std::ptr::null_mut();
    // SAFETY: Both process parameters name this process and result receives a new reduced-rights handle.
    let success = unsafe {
        let current = GetCurrentProcess();
        DuplicateHandle(
            current,
            handle.as_raw_handle(),
            current,
            &mut result,
            access,
            0,
            0,
        )
    };
    assert_ne!(success, 0);
    // SAFETY: DuplicateHandle succeeded and only the returned owner closes this duplicate.
    unsafe { OwnedHandle::from_raw_handle(result) }
}

fn assert_limits(job: &OwnedHandle) {
    let mut flags = 0;
    // SAFETY: The owned handle is valid and the flags output is writable.
    let success = unsafe { GetHandleInformation(job.as_raw_handle(), &mut flags) };
    assert_ne!(success, 0);
    assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // SAFETY: The query buffer matches the information class and has the advertised capacity.
    let success = unsafe {
        QueryInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw mut limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            std::ptr::null_mut(),
        )
    };
    assert_ne!(success, 0);
    assert_eq!(
        limits.BasicLimitInformation.LimitFlags,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    );
}

#[tokio::test]
async fn both_constructors_assign_before_resume() {
    let _serial = SERIAL.lock().await;
    if let Ok(role) = std::env::var("GARCON_JOB_TEST_ROLE") {
        return helper(&role).await;
    }
    for with_path in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let prepared = if with_path {
            ProcessGroupChild::prepare_with_child_path(
                std::env::current_exe().unwrap(),
                None,
                |cmd| {
                    cmd.envs(std::env::vars_os());
                    configure(cmd, root.path(), "parent");
                },
            )
            .await
            .unwrap()
        } else {
            ProcessGroupChild::prepare(command(root.path(), "parent"))
                .await
                .unwrap()
        };
        let job = &prepared.suspended.job;
        let leader = Observed::open(prepared.suspended.pid);
        assert_limits(job);
        assert!(leader.in_job(job));
        assert!(!root.path().join("grandchild").exists());
        let query = restricted(job, JOB_OBJECT_QUERY);
        let child = prepared.activate().await.unwrap();
        let grandchild = Observed::announced(root.path(), "grandchild").await;
        assert!(grandchild.in_job(&query));
        drop(query);
        drop(child);
        leader.exited().await;
        grandchild.exited().await;
    }
}

#[tokio::test]
async fn assignment_denied_never_runs_provider() {
    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();
    let job = windows_job::create().unwrap();
    let denied = restricted(&job, JOB_OBJECT_QUERY);
    assert_eq!(
        windows_job::configure(&denied).unwrap_err().stage,
        "configuration"
    );
    let failure = windows_job::Suspended::launch(command(root.path(), "marker"), denied)
        .await
        .err()
        .unwrap();
    let job_error = failure
        .get_ref()
        .unwrap()
        .downcast_ref::<JobLaunchError>()
        .unwrap();
    assert_eq!(job_error.stage, "assignment");
    assert!(job_error.cleanup.is_none());
    let mut prepared = ProcessGroupChild::prepare(command(root.path(), "marker"))
        .await
        .unwrap();
    let leader = Observed::open(prepared.suspended.pid);
    prepared.thread = restricted(&prepared.thread, THREAD_QUERY_LIMITED_INFORMATION);
    let error = timeout(LIMIT, prepared.activate())
        .await
        .unwrap()
        .err()
        .unwrap();
    assert_eq!(
        error
            .get_ref()
            .unwrap()
            .downcast_ref::<JobLaunchError>()
            .unwrap()
            .stage,
        "resume"
    );
    leader.exited().await;
    assert!(!root.path().join("ran").exists());
}

#[tokio::test]
async fn cancelled_launch_never_resumes() {
    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();
    let suspended = windows_job::Suspended::launch(
        command(root.path(), "marker"),
        windows_job::create().unwrap(),
    )
    .await
    .unwrap();
    let leader = Observed::open(suspended.pid);
    let lookup = suspended.main_thread();
    drop(suspended);
    leader.exited().await;
    drop(lookup.await);
    assert!(!root.path().join("ran").exists());
}

#[tokio::test]
async fn cancel_drop_and_reader_unwind_close_the_job() {
    let _serial = SERIAL.lock().await;
    let sibling_root = tempfile::tempdir().unwrap();
    let mut sibling = command(sibling_root.path(), "sibling").spawn().unwrap();
    let _observer = Observed::announced(sibling_root.path(), "sibling").await;
    for action in ["cancel", "drop", "reader", "output"] {
        let root = tempfile::tempdir().unwrap();
        let mut child = ProcessGroupChild::spawn(command(root.path(), "parent"))
            .await
            .unwrap();
        let leader = Observed::open(child.pid());
        let grandchild = Observed::announced(root.path(), "grandchild").await;
        match action {
            "cancel" => {
                child.start_kill().unwrap();
                timeout(LIMIT, child.reap(warn_sweep_failure))
                    .await
                    .unwrap()
                    .unwrap();
            }
            "drop" => drop(child),
            "reader" => {
                let guard = child.unwind_guard();
                assert!(
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                        let _guard = guard;
                        panic!("synthetic reader failure");
                    }))
                    .is_err()
                );
                leader.exited().await;
            }
            _ => {
                let mut future = Box::pin(child.wait_with_output(warn_sweep_failure));
                assert!(futures::poll!(&mut future).is_pending());
                drop(future);
            }
        }
        leader.exited().await;
        grandchild.exited().await;
        assert!(sibling.try_wait().unwrap().is_none());
    }
    sibling.kill().await.unwrap();
}

#[tokio::test]
async fn leader_exit_sweeps_pipe_holder() {
    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();
    let mut parent = command(root.path(), "pipe-parent");
    parent.stdout(Stdio::piped());
    let mut child = ProcessGroupChild::spawn(parent).await.unwrap();
    let _leader = Observed::open(child.pid());
    let grandchild = Observed::announced(root.path(), "grandchild").await;
    ready(root.path(), "release-leader", 1);
    let status = timeout(LIMIT, child.reap(warn_sweep_failure))
        .await
        .unwrap()
        .unwrap();
    assert!(status.success());
    let collected = timeout(LIMIT, child.wait_with_output(warn_sweep_failure))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(collected.status, status);
    grandchild.exited().await;
}

#[tokio::test]
async fn nested_job_preserves_outer_sibling() {
    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();
    let mut outer = ProcessGroupChild::spawn(command(root.path(), "owner"))
        .await
        .unwrap();
    let owner = Observed::open(outer.pid());
    let sibling = Observed::announced(root.path(), "sibling").await;
    let leader = Observed::announced(root.path(), "leader").await;
    let grandchild = Observed::announced(root.path(), "grandchild").await;
    ready(root.path(), "kill-inner", 1);
    leader.exited().await;
    grandchild.exited().await;
    assert!(sibling.running());
    assert!(owner.running());
    ready(root.path(), "release-owner", 1);
    assert!(
        timeout(LIMIT, outer.reap(warn_sweep_failure))
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn worker_exit_closes_last_handle() {
    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();
    let mut worker = command(root.path(), "owner").spawn().unwrap();
    let sibling = Observed::announced(root.path(), "sibling").await;
    let leader = Observed::announced(root.path(), "leader").await;
    let grandchild = Observed::announced(root.path(), "grandchild").await;
    assert!(leader.running() && grandchild.running() && sibling.running());
    timeout(LIMIT, worker.kill()).await.unwrap().unwrap();
    leader.exited().await;
    grandchild.exited().await;
    assert!(sibling.running());
}
