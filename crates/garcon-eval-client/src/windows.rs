use super::Process;
use std::{
    fs::File,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::ExitStatusExt,
    },
    path::Path,
    process::ExitStatus,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Isolation::*, *},
    System::{JobObjects::*, Pipes::CreatePipe, Threading::*},
};

const SUPERVISOR_EXIT: u32 = 0xe0000001;

pub(crate) fn terminated_by_supervisor(exit: ExitStatus) -> bool {
    exit.code() == Some(SUPERVISOR_EXIT as i32)
}

pub(crate) struct Child {
    process: OwnedHandle,
    _job: OwnedHandle,
    _profile: AppContainerProfile,
}
impl Child {
    pub(crate) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.status(0)
    }
    pub(crate) fn wait(&self) -> io::Result<ExitStatus> {
        self.status(INFINITE)?.ok_or(io::ErrorKind::TimedOut.into())
    }
    fn status(&self, timeout: u32) -> io::Result<Option<ExitStatus>> {
        let handle = self.process.as_raw_handle();
        let mut code = 0;
        // SAFETY: The process handle stays owned throughout the wait and query.
        unsafe {
            match WaitForSingleObject(handle, timeout) {
                WAIT_TIMEOUT => Ok(None),
                WAIT_OBJECT_0 if GetExitCodeProcess(handle, &mut code) != 0 => {
                    Ok(Some(ExitStatus::from_raw(code)))
                }
                _ => Err(io::Error::last_os_error()),
            }
        }
    }
    pub(crate) fn kill(&self) -> io::Result<()> {
        // SAFETY: The job belongs exclusively to this child.
        checked("TerminateJobObject", unsafe {
            TerminateJobObject(self._job.as_raw_handle(), SUPERVISOR_EXIT)
        })
    }
}

fn checked(operation: &str, ok: i32) -> io::Result<()> {
    if ok == 0 {
        let error = io::Error::last_os_error();
        Err(io::Error::new(
            error.kind(),
            format!("{operation}: {error}"),
        ))
    } else {
        Ok(())
    }
}

fn pipe() -> io::Result<(File, File)> {
    let (mut r, mut w) = (null_mut(), null_mut());
    // SAFETY: CreatePipe initializes both owned file handles on success.
    unsafe {
        checked("CreatePipe", CreatePipe(&mut r, &mut w, null(), 0))?;
        Ok((File::from_raw_handle(r), File::from_raw_handle(w)))
    }
}

pub fn confine() -> io::Result<()> {
    let mut token = null_mut();
    let mut isolated = 0u32;
    let mut len = 0;
    let mut job = 0;
    // SAFETY: Output buffers are sized for the requested token and job flags.
    unsafe {
        checked(
            "OpenProcessToken",
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token),
        )?;
        let token = OwnedHandle::from_raw_handle(token);
        checked(
            "GetTokenInformation",
            GetTokenInformation(
                token.as_raw_handle(),
                TokenIsAppContainer,
                (&raw mut isolated).cast(),
                4,
                &mut len,
            ),
        )?;
        checked(
            "IsProcessInJob",
            IsProcessInJob(GetCurrentProcess(), null_mut(), &mut job),
        )?;
    }
    if isolated == 0 || job == 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn worker_environment() -> io::Result<Vec<u16>> {
    let directory = std::env::var_os("LOCALAPPDATA")
        .filter(|path| Path::new(path).is_absolute())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA is unavailable"))?;
    Ok("LOCALAPPDATA="
        .encode_utf16()
        .chain(directory.encode_wide())
        .chain([0, 0])
        .collect())
}

struct AppContainerProfile {
    name: Vec<u16>,
    sid: PSID,
}

impl AppContainerProfile {
    fn create() -> io::Result<Self> {
        let name = wide(Path::new(&format!(
            "Garcon.Eval.{}",
            uuid::Uuid::new_v4().simple()
        )));
        let mut sid = null_mut();
        // SAFETY: The name is NUL terminated, no capabilities are requested and the SID outlives process creation.
        let result = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        if result < 0 {
            return Err(io::Error::other(format!(
                "CreateAppContainerProfile failed ({result:#x})"
            )));
        }
        Ok(Self { name, sid })
    }
}

impl Drop for AppContainerProfile {
    fn drop(&mut self) {
        // SAFETY: Only the successfully created profile owns this SID and its NUL-terminated name.
        unsafe {
            FreeSid(self.sid);
            DeleteAppContainerProfile(self.name.as_ptr());
        }
    }
}

pub(crate) fn spawn(path: &Path, dir: &Path, argument: &str) -> io::Result<Process> {
    let (stdin, input) = pipe()?;
    let (output, stdout) = pipe()?;
    let (_, stderr) = pipe()?;
    let handles = [
        stdin.as_raw_handle(),
        stdout.as_raw_handle(),
        stderr.as_raw_handle(),
    ];
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
        | JOB_OBJECT_LIMIT_PROCESS_MEMORY
        | JOB_OBJECT_LIMIT_PROCESS_TIME
        | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    limits.BasicLimitInformation.PerProcessUserTimeLimit = 110_000_000;
    limits.ProcessMemoryLimit = 384 << 20;
    let mut caps = SECURITY_CAPABILITIES::default();
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    [
        startup.StartupInfo.hStdInput,
        startup.StartupInfo.hStdOutput,
        startup.StartupInfo.hStdError,
    ] = handles;
    let mut info = PROCESS_INFORMATION::default();
    let mut size = 0;
    let mut command_line: Vec<u16> = ['"' as u16]
        .into_iter()
        .chain(path.as_os_str().encode_wide())
        .chain("\" ".encode_utf16())
        .chain(argument.encode_utf16())
        .chain([0])
        .collect();
    let environment = worker_environment()?;
    let profile = AppContainerProfile::create()?;
    caps.AppContainerSid = profile.sid;
    // SAFETY: All attribute buffers, the SID and inherited handles remain live until CreateProcessW returns. Each successful allocation transfers once.
    unsafe {
        for h in handles {
            checked(
                "SetHandleInformation",
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT),
            )?;
        }
        let raw = CreateJobObjectW(null(), null());
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(raw);
        checked(
            "SetInformationJobObject",
            SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            ),
        )?;
        InitializeProcThreadAttributeList(null_mut(), 3, 0, &mut size);
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        checked(
            "InitializeProcThreadAttributeList",
            InitializeProcThreadAttributeList(list, 3, 0, &mut size),
        )?;
        startup.lpAttributeList = list;
        let result = (|| {
            for (attr, value, len) in [
                (
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                    handles.as_ptr().cast(),
                    size_of_val(&handles),
                ),
                (
                    PROC_THREAD_ATTRIBUTE_JOB_LIST,
                    (&raw const raw).cast(),
                    size_of_val(&raw),
                ),
                (
                    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                    (&raw const caps).cast(),
                    size_of_val(&caps),
                ),
            ] {
                checked(
                    "UpdateProcThreadAttribute",
                    UpdateProcThreadAttribute(
                        list,
                        0,
                        attr as usize,
                        value,
                        len,
                        null_mut(),
                        null(),
                    ),
                )?;
            }
            checked(
                "CreateProcessW",
                CreateProcessW(
                    wide(path).as_ptr(),
                    command_line.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                    environment.as_ptr().cast(),
                    wide(dir).as_ptr(),
                    &startup.StartupInfo,
                    &mut info,
                ),
            )
        })();
        DeleteProcThreadAttributeList(list);
        result?;
        CloseHandle(info.hThread);
        Ok(Process {
            input: Box::new(input),
            output: Box::new(output),
            child: Child {
                process: OwnedHandle::from_raw_handle(info.hProcess),
                _job: job,
                _profile: profile,
            },
        })
    }
}
