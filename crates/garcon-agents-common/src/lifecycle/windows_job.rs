use std::{
    cell::Cell,
    io,
    mem::{offset_of, size_of},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    rc::{Rc, Weak},
};
use tokio::process::{Child, Command};
use windows_sys::Win32::{
    Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Threading::{
            CREATE_SUSPENDED, GetProcessIdOfThread, OpenThread, ResumeThread,
            THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
        },
    },
};

use crate::spawn_failure::JobLaunchError;

fn failure(stage: &'static str, source: io::Error) -> JobLaunchError {
    JobLaunchError {
        stage,
        source,
        cleanup: None,
    }
}

pub(super) fn configure(job: &OwnedHandle) -> Result<(), JobLaunchError> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: The owned job and initialized extended limits remain live for the exact buffer length.
    if unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    } == 0
    {
        return Err(failure("configuration", io::Error::last_os_error()));
    }
    Ok(())
}

pub(super) fn create() -> Result<OwnedHandle, JobLaunchError> {
    // SAFETY: Null attributes and name request an unnamed job with a non-inheritable handle.
    let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if handle.is_null() {
        return Err(failure("creation", io::Error::last_os_error()));
    }
    // SAFETY: CreateJobObjectW returned a new non-null handle with a single owner.
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    configure(&job)?;
    Ok(job)
}

pub(super) struct Job(Rc<Cell<Option<OwnedHandle>>>);

impl Job {
    pub(super) fn close(&self) {
        drop(self.0.take());
    }

    pub(super) fn unwind_guard(&self) -> ProcessGroupUnwindGuard {
        ProcessGroupUnwindGuard {
            job: Rc::downgrade(&self.0),
            armed: Rc::new(Cell::new(true)),
        }
    }
}

#[must_use]
pub struct ProcessGroupUnwindGuard {
    job: Weak<Cell<Option<OwnedHandle>>>,
    armed: Rc<Cell<bool>>,
}

pub struct ProcessGroupDisarm(Weak<Cell<bool>>);

impl ProcessGroupDisarm {
    pub fn disarm(&self) {
        if let Some(armed) = self.0.upgrade() {
            armed.set(false);
        }
    }
}

impl ProcessGroupUnwindGuard {
    pub fn disarm(&self) {
        self.armed.set(false);
    }

    pub fn disarm_handle(&self) -> ProcessGroupDisarm {
        ProcessGroupDisarm(Rc::downgrade(&self.armed))
    }
}

impl Drop for ProcessGroupUnwindGuard {
    fn drop(&mut self) {
        if self.armed.get()
            && let Some(job) = self.job.upgrade()
        {
            drop(job.take());
        }
    }
}

pub(super) struct Suspended {
    pub(super) job: OwnedHandle,
    pub(super) child: Child,
    pub(super) pid: u32,
}

impl Suspended {
    pub(super) async fn launch(mut command: Command, job: OwnedHandle) -> io::Result<Self> {
        let mut child = command
            .creation_flags(CREATE_SUSPENDED)
            .kill_on_drop(false)
            .spawn()?;
        match assign(&job, &child) {
            Ok(pid) => Ok(Self { job, child, pid }),
            Err(mut error) => {
                error.cleanup = match child.start_kill() {
                    Ok(()) => child.wait().await.err(),
                    Err(error) => Some(error),
                };
                Err(io::Error::other(error))
            }
        }
    }

    pub(super) fn main_thread(
        &self,
    ) -> impl Future<Output = Result<OwnedHandle, JobLaunchError>> + use<> {
        let pid = self.pid;
        let lookup = tokio::task::spawn_blocking(move || find_thread(pid));
        async move {
            lookup
                .await
                .map_err(|error| failure("thread lookup", error.into()))?
        }
    }

    pub(super) fn resume(
        mut self,
        thread: OwnedHandle,
    ) -> Result<(Job, Child, u32), (Box<Child>, JobLaunchError)> {
        let result = match self.child.try_wait() {
            Ok(None) => resume_thread(&thread),
            Ok(Some(_)) => Err(failure(
                "verification",
                io::Error::other("Suspended process exited"),
            )),
            Err(error) => Err(failure("verification", error)),
        };
        match result {
            Ok(()) => Ok((
                Job(Rc::new(Cell::new(Some(self.job)))),
                self.child,
                self.pid,
            )),
            Err(error) => Err((Box::new(self.child), error)),
        }
    }
}

fn assign(job: &OwnedHandle, child: &Child) -> Result<u32, JobLaunchError> {
    let Some((pid, process)) = child.id().zip(child.raw_handle()) else {
        return Err(failure(
            "assignment",
            io::Error::other("Missing suspended child handle"),
        ));
    };
    // SAFETY: The child and job own the process and job handles throughout assignment.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) } == 0 {
        return Err(failure("assignment", io::Error::last_os_error()));
    }
    Ok(pid)
}

fn thread_id(snapshot: &OwnedHandle, pid: u32) -> io::Result<u32> {
    let mut entry = THREADENTRY32::default();
    let mut first = true;
    let mut id = None;
    loop {
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        // SAFETY: The caller retains the snapshot and entry has its full writable size on every call.
        let read = unsafe {
            if first {
                Thread32First(snapshot.as_raw_handle(), &mut entry)
            } else {
                Thread32Next(snapshot.as_raw_handle(), &mut entry)
            }
        };
        if read == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
                return Err(error);
            }
            break;
        }
        first = false;
        if (entry.dwSize as usize)
            < offset_of!(THREADENTRY32, th32OwnerProcessID) + size_of::<u32>()
        {
            return Err(io::Error::other("Incomplete thread snapshot entry"));
        }
        if entry.th32OwnerProcessID == pid && id.replace(entry.th32ThreadID).is_some() {
            return Err(io::Error::other("Ambiguous suspended process threads"));
        }
    }
    id.ok_or_else(|| io::Error::other("Missing suspended process thread"))
}

fn find_thread(pid: u32) -> Result<OwnedHandle, JobLaunchError> {
    // SAFETY: TH32CS_SNAPTHREAD ignores the process ID and returns a caller-owned snapshot on success.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if raw == INVALID_HANDLE_VALUE || raw.is_null() {
        return Err(failure("thread snapshot", io::Error::last_os_error()));
    }
    // SAFETY: The snapshot is valid and has not been transferred or closed.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
    let id = thread_id(&snapshot, pid).map_err(|error| failure("thread lookup", error))?;
    // SAFETY: OpenThread validates the snapshot ID and returns a new non-inheritable handle.
    let raw = unsafe {
        OpenThread(
            THREAD_QUERY_LIMITED_INFORMATION | THREAD_SUSPEND_RESUME,
            0,
            id,
        )
    };
    if raw.is_null() {
        return Err(failure("open thread", io::Error::last_os_error()));
    }
    // SAFETY: The successful OpenThread transferred sole ownership of this non-null handle.
    let thread = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: The owned thread remains open and has query rights.
    let owner = unsafe { GetProcessIdOfThread(thread.as_raw_handle()) };
    if owner == 0 {
        return Err(failure("thread verification", io::Error::last_os_error()));
    }
    if owner != pid {
        return Err(failure(
            "thread verification",
            io::Error::other("Suspended thread changed owner"),
        ));
    }
    Ok(thread)
}

fn resume_thread(thread: &OwnedHandle) -> Result<(), JobLaunchError> {
    // SAFETY: The caller owns the verified main thread of the assigned process.
    match unsafe { ResumeThread(thread.as_raw_handle()) } {
        1 => Ok(()),
        u32::MAX => Err(failure("resume", io::Error::last_os_error())),
        _ => Err(failure(
            "resume",
            io::Error::other("Unexpected thread suspend count"),
        )),
    }
}
