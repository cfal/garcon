use std::{
    env,
    os::unix::{fs::chown, process::ExitStatusExt},
    process::Stdio,
    time::Duration,
};

use rustix::process::{Signal, getuid};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdout, Command},
};

use super::*;
use crate::Generation;

const TITLE: &str = "unix::tests::accounts::real_accounts_and_namespace";
const REQUEST: &[u8] = b"GET /api/v1/cli/context HTTP/1.1\r\nHost: localhost\r\n\r\n";

#[derive(Clone, Copy)]
struct Account {
    uid: u32,
    gid: u32,
}

fn number(key: &str) -> u32 {
    env::var(key).unwrap().parse().unwrap()
}

impl Account {
    fn command(self, fixture: &Path, role: &str, operation: &str) -> Command {
        let mut child = Command::new(fixture.join("witness"));
        child
            .current_dir(fixture)
            .uid(self.uid)
            .gid(self.gid)
            .env_clear()
            .env("WITNESS_UID", self.uid.to_string())
            .env("WITNESS_ROLE", role)
            .env("WITNESS_OP", operation)
            .args(["--exact", TITLE, "--ignored", "--nocapture"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        child
    }
}

async fn run(child: &mut Command) -> String {
    let output = child.spawn().unwrap().wait_with_output().await.unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success(), "{child:?}: {stdout}");
    assert!(stdout.contains("1 passed; 0 failed; 0 ignored"), "{stdout}");
    stdout
}

async fn start(child: &mut Command) -> (Child, Lines<BufReader<ChildStdout>>, String) {
    let mut child = child.spawn().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = marker(&mut output, "ready: ").await;
    (child, output, ready)
}

async fn marker(output: &mut Lines<BufReader<ChildStdout>>, label: &str) -> String {
    while let Some(line) = output.next_line().await.unwrap() {
        if let Some((_, value)) = line.split_once(label) {
            return value.to_owned();
        }
    }
    panic!("missing child witness: {label}");
}

fn mode(path: &Path, value: u32) {
    fs::set_permissions(path, Permissions::from_mode(value)).unwrap();
}

fn owner(path: &Path, account: Account) {
    chown(path, Some(account.uid), Some(account.gid)).unwrap();
}

fn identity(path: &Path) -> (u64, u64) {
    let metadata = fs::symlink_metadata(path).unwrap();
    (metadata.dev(), metadata.ino())
}

async fn witness() {
    assert_eq!(geteuid().as_raw(), 0, "run the privileged harness");
    let same = Account {
        uid: number("GARCON_IPC_OWNER_UID"),
        gid: number("GARCON_IPC_OWNER_GID"),
    };
    let other = Account {
        uid: number("GARCON_IPC_OTHER_UID"),
        gid: number("GARCON_IPC_OTHER_GID"),
    };
    assert_ne!(same.uid, 0);
    assert_ne!(other.uid, 0);
    assert_ne!(same.uid, other.uid);
    let fixture = tempfile::Builder::new()
        .prefix("gipc-")
        .tempdir_in("/var/tmp")
        .unwrap();
    let fixture_path = fs::canonicalize(fixture.path()).unwrap();
    mode(&fixture_path, 0o755);
    let witness = fixture_path.join("witness");
    fs::copy(env::current_exe().unwrap(), &witness).unwrap();
    mode(&witness, 0o755);

    for (role, relative) in [("controller", ".ipc"), ("executor", "executor/.ipc")] {
        let root = fixture_path.join(role);
        fs::create_dir(&root).unwrap();
        owner(&root, same);
        mode(&root, 0o755);
        if role == "executor" {
            fs::create_dir(root.join("executor")).unwrap();
            owner(&root.join("executor"), same);
            mode(&root.join("executor"), 0o755);
        }
        let dir = root.join(relative);
        let socket = dir.join(SOCKET);
        let (mut server, mut output, generation) =
            start(&mut same.command(&fixture_path, role, "incumbent")).await;
        let incumbent = identity(&socket);
        let directory = identity(&dir);
        let mut positive = same.command(&fixture_path, role, "owner");
        positive.env("WITNESS_GENERATION", &generation);
        run(&mut positive).await;
        assert_eq!(marker(&mut output, "dispatch: ").await, "1");
        run(&mut same.command(&fixture_path, role, "contender")).await;
        assert_eq!(identity(&socket), incumbent);

        let foreign = |op| other.command(&fixture_path, role, op);
        assert!(run(&mut foreign("private")).await.contains("kernel denial"));
        // Relax only the fixture's filesystem permissions to reach the accept-side credential check.
        mode(&dir, 0o755);
        assert!(run(&mut foreign("directory")).await.contains("mode 0700"));
        mode(&socket, 0o666);
        run(&mut foreign("foreign-stream")).await;
        let error = marker(&mut output, "rejected: ").await;
        assert_eq!(error, Error::PeerMismatch.to_string());

        mode(&socket, 0o600);
        mode(&dir, 0o700);
        run(&mut positive).await;
        assert_eq!(marker(&mut output, "dispatch: ").await, "2");
        server.start_kill().unwrap();
        assert_eq!(
            server.wait().await.unwrap().signal(),
            Some(Signal::KILL.as_raw())
        );
        assert_eq!(identity(&socket), incumbent);

        let (mut successor, mut output, next_generation) =
            start(&mut same.command(&fixture_path, role, "rebind")).await;
        assert_ne!(generation, next_generation);
        assert_eq!(identity(&dir), directory);
        positive.env("WITNESS_GENERATION", &next_generation);
        run(&mut positive).await;
        assert_eq!(marker(&mut output, "dispatch: ").await, "1");
        assert!(successor.wait().await.unwrap().success());
        assert!(fs::read_dir(&dir).unwrap().next().is_none());

        // Pass one more metadata check at a time without changing the socket's kernel peer.
        let (mut raw, mut output, raw_uid) =
            start(&mut same.command(&fixture_path, role, "read-foreign")).await;
        assert_eq!(raw_uid, same.uid.to_string());
        owner(&dir, other);
        assert!(
            run(&mut foreign("socket-owner"))
                .await
                .contains("owned by the current user")
        );
        owner(&socket, other);
        mode(&socket, 0o666);
        assert!(run(&mut foreign("socket-mode")).await.contains("mode 0600"));
        mode(&socket, 0o600);
        run(&mut foreign("peer")).await;
        assert_eq!(
            marker(&mut output, "received: ").await,
            format!("uid={} bytes=0", other.uid)
        );
        assert!(raw.wait().await.unwrap().success());
        eprintln!(
            "{role}: owner UID {} dispatched before and after foreign UID {} was refused at accept ({error}); zero foreign preface bytes or dispatches. Foreign connect refused by directory access, directory metadata, socket owner, socket mode, then OS peer credentials (zero request bytes). Live inode preserved; killed inode was stale; rebind {generation} -> {next_generation}, same directory, no nodes after close.",
            same.uid, other.uid,
        );
    }
}

async fn child(operation: &str) {
    assert_eq!(getuid().as_raw(), number("WITNESS_UID"));
    assert_eq!(geteuid().as_raw(), number("WITNESS_UID"));
    let role_name = env::var("WITNESS_ROLE").unwrap();
    let role = match role_name.as_str() {
        "controller" => RuntimeKind::Controller,
        "executor" => RuntimeKind::Executor,
        _ => panic!("unknown role: {role_name}"),
    };
    let endpoint = Endpoint::resolve(&env::current_dir().unwrap().join(role_name), role)
        .await
        .unwrap();
    match operation {
        "incumbent" | "rebind" => {
            if operation == "rebind" {
                assert!(endpoint.is_present().await.unwrap());
                assert!(matches!(endpoint.connect(None).await, Err(Error::Stale(_))));
            }
            let mut listener = endpoint.listen().await.unwrap();
            println!("ready: {}", listener.generation());
            dispatch(&mut listener, 1).await;
            if operation == "incumbent" {
                let error = listener
                    .accept()
                    .await
                    .expect_err("foreign stream admitted");
                assert!(matches!(error, Error::PeerMismatch));
                println!("rejected: {error}");
                dispatch(&mut listener, 2).await;
                std::future::pending::<()>().await;
            }
            listener.close().await.unwrap();
        }
        "owner" => {
            let generation: Generation = env::var("WITNESS_GENERATION").unwrap().parse().unwrap();
            let mut connection = endpoint.connect(Some(generation)).await.unwrap();
            assert_eq!(connection.generation, generation);
            connection.stream.write_all(REQUEST).await.unwrap();
        }
        "contender" => assert!(matches!(endpoint.listen().await, Err(Error::Busy(_)))),
        "foreign-stream" => {
            let mut stream = ClientStream::connect(&endpoint.address.path).await.unwrap();
            let mut bytes = Vec::new();
            let read = stream.read_to_end(&mut bytes).await;
            assert!(read.is_ok() || read.unwrap_err().kind() == io::ErrorKind::ConnectionReset);
            assert!(bytes.is_empty(), "foreign client received a preface");
        }
        "read-foreign" => {
            let listener = UnixListener::bind(&endpoint.address.path).unwrap();
            println!("ready: {}", geteuid().as_raw());
            // The client closes a refused stream before the observer can query its credentials.
            let (mut control, _) = listener.accept().await.unwrap();
            let peer = control.peer_cred().unwrap().uid();
            control.write_all(b"\0").await.unwrap();
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            stream.read_to_end(&mut bytes).await.unwrap();
            println!("received: uid={peer} bytes={}", bytes.len());
        }
        "peer" => {
            let mut control = ClientStream::connect(&endpoint.address.path).await.unwrap();
            assert_eq!(control.read_u8().await.unwrap(), 0);
            assert!(matches!(
                endpoint.connect(None).await,
                Err(Error::PeerMismatch)
            ));
        }
        "private" | "directory" | "socket-owner" | "socket-mode" => {
            let Err(Error::PermissionDenied(error)) = endpoint.connect(None).await else {
                panic!("unexpected result for {operation}");
            };
            match operation {
                "private" => {
                    assert_eq!(error.raw_os_error(), Some(Errno::ACCESS.raw_os_error()));
                    let result = ClientStream::connect(&endpoint.address.path).await;
                    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
                    println!("kernel denial: {error}");
                }
                "directory" => assert_eq!(
                    error.to_string(),
                    "CLI IPC directory must be owned by the current user and have mode 0700"
                ),
                "socket-owner" => assert_eq!(
                    error.to_string(),
                    "CLI socket must be owned by the current user"
                ),
                "socket-mode" => assert_eq!(error.to_string(), "CLI socket must have mode 0600"),
                _ => unreachable!(),
            }
            println!("{error}");
        }
        _ => panic!("unknown witness operation: {operation}"),
    }
}

async fn dispatch(listener: &mut crate::Listener, count: u32) {
    let mut stream = listener.accept().await.unwrap();
    let mut received = Vec::new();
    stream.read_to_end(&mut received).await.unwrap();
    assert_eq!(received, REQUEST);
    println!("dispatch: {count}");
}

#[tokio::test]
#[ignore = "requires the privileged Unix two-account harness"]
async fn real_accounts_and_namespace() {
    if let Ok(operation) = env::var("WITNESS_OP") {
        timeout(Duration::from_secs(15), child(&operation))
            .await
            .unwrap();
    } else {
        timeout(Duration::from_secs(30), witness()).await.unwrap();
    }
}
