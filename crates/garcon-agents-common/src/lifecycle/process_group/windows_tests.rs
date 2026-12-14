use std::{
    io::Read,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncWriteExt, time::timeout};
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

const LIMIT: Duration = Duration::from_secs(15);
const HELPER: &str =
    "lifecycle::process_group::windows_tests::both_constructors_assign_before_resume";

fn configure(command: &mut Command, root: &Path, role: &str) {
    command
        .args(["--exact", HELPER])
        .env("GARCON_JOB_TEST_ROLE", role)
        .env("GARCON_JOB_TEST_DIR", root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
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

fn release_signal() {
    std::io::stdin().read_exact(&mut [0]).unwrap();
}

async fn helper(role: &str) {
    let root = std::path::PathBuf::from(std::env::var_os("GARCON_JOB_TEST_DIR").unwrap());
    match role {
        "parent" => {
            let mut grandchild = command(&root, "waiting");
            let mut grandchild = grandchild
                .stdout(Stdio::inherit())
                .kill_on_drop(false)
                .spawn()
                .unwrap();
            ready(&root, "grandchild", grandchild.id().unwrap());
            release_signal();
            assert!(grandchild.try_wait().unwrap().is_none());
        }
        "waiting" => std::thread::park_timeout(Duration::from_secs(90)),
        "marker" => ready(&root, "ran", std::process::id()),
        "owner" => {
            let mut sibling = command(&root, "waiting").spawn().unwrap();
            ready(&root, "sibling", sibling.id().unwrap());
            let mut child = ProcessGroupChild::spawn(command(&root, "parent"))
                .await
                .unwrap();
            ready(&root, "leader", child.pid());
            release_signal();
            child.start_kill().unwrap();
            child.reap(warn_sweep_failure).await.unwrap();
            assert!(sibling.try_wait().unwrap().is_none());
            release_signal();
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
                        tokio::task::yield_now().await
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
            // SAFETY: Only this test's synthetic child is targeted through its retained handle.
            unsafe { TerminateProcess(self.0.as_raw_handle(), 1) };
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
        assert_limits(job);
        let leader = Observed::open(prepared.suspended.pid);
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
    let mut sibling = command(Path::new("."), "waiting").spawn().unwrap();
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
    let root = tempfile::tempdir().unwrap();
    let mut child = ProcessGroupChild::spawn(command(root.path(), "parent"))
        .await
        .unwrap();
    let grandchild = Observed::announced(root.path(), "grandchild").await;
    child.take_stdin().unwrap().write_all(b"x").await.unwrap();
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
    let root = tempfile::tempdir().unwrap();
    let mut outer = ProcessGroupChild::spawn(command(root.path(), "owner"))
        .await
        .unwrap();
    let mut input = outer.take_stdin().unwrap();
    let leader = Observed::announced(root.path(), "leader").await;
    let grandchild = Observed::announced(root.path(), "grandchild").await;
    input.write_all(b"x").await.unwrap();
    leader.exited().await;
    grandchild.exited().await;
    let sibling = Observed::announced(root.path(), "sibling").await;
    assert!(sibling.running());
    let owner = Observed::open(outer.pid());
    assert!(owner.running());
    input.write_all(b"x").await.unwrap();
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
    let root = tempfile::tempdir().unwrap();
    let mut worker = command(root.path(), "owner").spawn().unwrap();
    let _sibling = Observed::announced(root.path(), "sibling").await;
    let leader = Observed::announced(root.path(), "leader").await;
    let grandchild = Observed::announced(root.path(), "grandchild").await;
    worker.kill().await.unwrap();
    leader.exited().await;
    grandchild.exited().await;
}
