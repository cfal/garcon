use std::{env, io::Read, os::unix::net::UnixStream, path::Path};

pub fn hold_at(path: &Path, phase: &str) {
    if env::var_os("GARCON_RS_TEST_GATE_PHASE").as_deref() != Some(phase.as_ref())
        || env::var_os("GARCON_RS_TEST_GATE_TARGET").as_deref() != Some(path.as_os_str())
    {
        return;
    }
    let socket = env::var_os("GARCON_RS_TEST_GATE_SOCKET").expect("crash gate socket path");
    match UnixStream::connect(socket) {
        Ok(mut stream) => {
            let _ = stream.read(&mut [0]);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => panic!("cannot reach crash gate at {phase}: {error}"),
    }
}
