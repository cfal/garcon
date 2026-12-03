use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    time::{Duration, Instant},
};

use garcon_ipc::{Endpoint, RuntimeKind};
use serde_json::json;
use windows_sys::Win32::{
    Foundation::{
        ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    },
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess,
            WaitForSingleObject,
        },
    },
};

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

fn descendants(mut roots: BTreeSet<u32>) -> io::Result<Vec<u32>> {
    // SAFETY: The process-list snapshot has no target-process pointer.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The valid snapshot handle is owned.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: PROCESSENTRY32W is a C out buffer of integers and UTF-16 code units.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut parents = BTreeMap::new();
    // SAFETY: Both Win32 operations take an open snapshot and writable, sized entry.
    unsafe {
        if Process32FirstW(snapshot.as_raw_handle(), &mut entry) == 0 {
            return Err(io::Error::last_os_error());
        }
        loop {
            parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            if Process32NextW(snapshot.as_raw_handle(), &mut entry) == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
                    return Err(error);
                }
                break;
            }
        }
    }
    let mut found = Vec::new();
    loop {
        let before = found.len();
        for (&pid, parent) in &parents {
            if roots.contains(parent) && roots.insert(pid) {
                found.push(pid);
            }
        }
        if before == found.len() {
            return Ok(found);
        }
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
    let root = process(pid, PROCESS_SYNCHRONIZE | PROCESS_TERMINATE)?;
    if signalled(&root, 0)? {
        return Err(io::Error::other("fixture process exited before forced teardown").into());
    }
    let endpoint = Endpoint::resolve(config, role_kind).await?;
    let old_generation = endpoint.connect(None).await?.generation;
    let mut children = Vec::new();
    let child_pids = descendants(BTreeSet::from([pid]))?;
    for &child in &child_pids {
        match process(child, PROCESS_SYNCHRONIZE) {
            Ok(handle) => children.push((child, handle)),
            Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {}
            Err(error) => return Err(error.into()),
        }
    }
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
    for (child, handle) in &children {
        if !signalled(handle, 0)? {
            return Err(io::Error::other(format!(
                "fixture child {child} survived forced teardown"
            ))
            .into());
        }
    }
    let remaining = descendants(std::iter::once(pid).chain(child_pids).collect())?;
    if !remaining.is_empty() {
        return Err(io::Error::other(format!(
            "fixture descendants survived forced teardown: {remaining:?}"
        ))
        .into());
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
