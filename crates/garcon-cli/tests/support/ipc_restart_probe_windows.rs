use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    mem::size_of,
    net::{Ipv4Addr, TcpStream},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

use garcon_ipc::{Endpoint, RuntimeKind};
use serde_json::json;
use windows_sys::Win32::{
    Foundation::{
        ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, FILETIME, INVALID_HANDLE_VALUE,
        WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        SystemInformation::GetSystemTimeAsFileTime,
        Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
        },
    },
};

use super::ipc_teardown_descendants::{Identity, Parent, ProcessRecord, descendants};

fn process(pid: u32, access: u32) -> io::Result<OwnedHandle> {
    // SAFETY: OpenProcess returns a new handle or null; no inheritance is requested.
    let raw = unsafe { OpenProcess(access, 0, pid) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The non-null handle was transferred by OpenProcess.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn signalled(handle: &OwnedHandle, millis: u32) -> io::Result<bool> {
    // SAFETY: Caller holds an open process handle with SYNCHRONIZE access.
    match unsafe { WaitForSingleObject(handle.as_raw_handle(), millis) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}

fn process_snapshot() -> io::Result<BTreeMap<u32, PROCESSENTRY32W>> {
    // SAFETY: The process-list snapshot has no target-process pointer.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The valid snapshot handle is owned.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut entries = BTreeMap::new();
    // SAFETY: Both Win32 operations take an open snapshot and writable, sized entry.
    unsafe {
        if Process32FirstW(snapshot.as_raw_handle(), &mut entry) == 0 {
            return Err(io::Error::last_os_error());
        }
        loop {
            entries.insert(entry.th32ProcessID, entry);
            if Process32NextW(snapshot.as_raw_handle(), &mut entry) == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
                    return Err(error);
                }
                break;
            }
        }
    }
    Ok(entries)
}

fn file_time(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

fn process_times(handle: &OwnedHandle) -> io::Result<(u64, u64)> {
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: The handle has PROCESS_QUERY_LIMITED_INFORMATION and all outputs are writable.
    if unsafe {
        GetProcessTimes(
            handle.as_raw_handle(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok((file_time(created), file_time(exited)))
}

#[derive(Default)]
struct Snapshot {
    records: BTreeMap<u32, ProcessRecord>,
    handles: BTreeMap<u32, OwnedHandle>,
}

impl Snapshot {
    fn capture(roots: impl IntoIterator<Item = u32>) -> io::Result<Self> {
        let mut before = FILETIME::default();
        // SAFETY: The output points to a writable FILETIME.
        unsafe { GetSystemTimeAsFileTime(&mut before) };
        let entries = process_snapshot()?;
        let mut relevant: BTreeSet<_> = roots.into_iter().collect();
        loop {
            let before = relevant.len();
            for entry in entries.values() {
                if relevant.contains(&entry.th32ParentProcessID) {
                    relevant.insert(entry.th32ProcessID);
                }
            }
            if relevant.len() == before {
                break;
            }
        }

        let mut snapshot = Self::default();
        for pid in relevant {
            let Some(entry) = entries.get(&pid) else {
                continue;
            };
            let handle = match process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE)
            {
                Ok(handle) => handle,
                Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {
                    continue;
                }
                Err(error) => return Err(error),
            };
            let (created, _) = process_times(&handle)?;
            // ToolHelp has no creation time. For a potentially reused PID, reread the
            // row while the handle pins the process object and its PID.
            let refreshed;
            let entry = if created >= file_time(before) {
                refreshed = process_snapshot()?;
                let Some(entry) = refreshed.get(&pid) else {
                    continue;
                };
                entry
            } else {
                entry
            };
            let image_end = entry
                .szExeFile
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(entry.szExeFile.len());
            snapshot.records.insert(
                pid,
                ProcessRecord {
                    id: Identity { pid, created },
                    parent_pid: entry.th32ParentProcessID,
                    image: String::from_utf16_lossy(&entry.szExeFile[..image_end]),
                },
            );
            snapshot.handles.insert(pid, handle);
        }
        Ok(snapshot)
    }
}

pub(super) async fn run(
    pid: u32,
    config: &Path,
    role: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let role_kind = match role {
        "controller" => RuntimeKind::Controller,
        "executor" => RuntimeKind::Executor,
        _ => return Err(io::Error::other("invalid fixture role").into()),
    };
    let root = process(
        pid,
        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE,
    )?;
    if signalled(&root, 0)? {
        return Err(io::Error::other("fixture process exited before forced teardown").into());
    }
    let endpoint = Endpoint::resolve(config, role_kind).await?;
    let old_generation = endpoint.connect(None).await?.generation;
    let root_id = Identity {
        pid,
        created: process_times(&root)?.0,
    };
    let ready = Snapshot::capture([pid])?;
    let children = descendants(
        [Parent {
            id: root_id,
            exited: None,
        }],
        &ready.records,
    );
    let child_pids: Vec<_> = children.iter().map(|child| child.process.id.pid).collect();
    super::report(json!({ "phase": "ready", "pid": pid, "children": child_pids }))?;
    let mut command = String::new();
    io::stdin().read_line(&mut command)?;
    if command.trim_end() != "terminate" || signalled(&root, 0)? {
        return Err(io::Error::other("fixture no longer live or termination not requested").into());
    }
    // SAFETY: This is the original owned child handle, not a fresh PID lookup after exit.
    if unsafe { TerminateProcess(root.as_raw_handle(), 1) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    if !signalled(&root, 10_000)? {
        return Err(io::Error::other("fixture process survived forced teardown").into());
    }
    let mut exited = vec![Parent {
        id: root_id,
        exited: Some(process_times(&root)?.1),
    }];
    // A managed Local worker stops on its own once the controller's end of its
    // stdin closes, so descendants share a bounded exit deadline.
    let child_deadline = Instant::now() + Duration::from_secs(5);
    let remaining = || {
        u32::try_from(
            child_deadline
                .saturating_duration_since(Instant::now())
                .as_millis(),
        )
        .unwrap_or(u32::MAX)
    };
    for child in &children {
        let handle = &ready.handles[&child.process.id.pid];
        if !signalled(handle, remaining())? {
            return Err(child.survivor_error().into());
        }
        exited.push(Parent {
            id: child.process.id,
            exited: Some(process_times(handle)?.1),
        });
    }
    let after = Snapshot::capture(exited.iter().map(|parent| parent.id.pid))?;
    for child in descendants(exited, &after.records) {
        if !signalled(&after.handles[&child.process.id.pid], remaining())? {
            return Err(child.survivor_error().into());
        }
    }
    let start = Instant::now();
    while endpoint.is_present().await? {
        if start.elapsed() >= Duration::from_secs(5) {
            return Err(
                io::Error::other("fixture's pipe remained present after process exit").into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The fixture exclusively owns this root. Bind only the pipe, never touch either lease.
    let listener = endpoint.listen().await?;
    let new_generation = listener.generation();
    listener.close().await?;
    if new_generation == old_generation || endpoint.is_present().await? {
        return Err(io::Error::other(
            "replacement pipe did not get a new generation or did not close",
        )
        .into());
    }
    super::report(
        json!({ "phase": "released", "pid": pid, "oldGeneration": old_generation.to_string(),
        "newGeneration": new_generation.to_string(), "descendantsRemaining": 0 }),
    )?;
    Ok(())
}

pub(super) async fn survivor_fixture(
    config: &Path,
    port: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let endpoint = Endpoint::resolve(config, RuntimeKind::Controller).await?;
    let mut listener = endpoint.listen().await?;
    let mut child = Command::new(std::env::current_exe()?)
        .args(["windows-teardown-survivor", port])
        .spawn()?;
    drop(listener.accept().await?);
    child.wait()?;
    Ok(())
}

pub(super) fn hold_survivor(port: u16) -> io::Result<()> {
    let mut release = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    super::report(json!(std::process::id()))?;
    // The test holds this connection independently of the fixture root.
    io::copy(&mut release, &mut io::sink())?;
    Ok(())
}
