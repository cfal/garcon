//! Workspace lease custody at controller shutdown in both ledger modes.
//! A separate OS process claims the workspace while the outgoing controller lives.

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    process::Stdio,
};

use garcon_base::{
    json_file_store::testing::hold_rename,
    log::create_logger,
    workspace_lease::{AcquireWorkspaceLeaseError, WorkspaceLeaseOptions, acquire_workspace_lease},
};
use garcon_ledger::{
    contracts::{
        LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, RunOrigin, RunOutcome, TranscriptViewId,
    },
    store::{ActivityReadFault, InitializeViewInput, TranscriptLedgerStore},
};
use rusqlite::{Connection, OpenFlags};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::oneshot,
    task::LocalSet,
    time::{Duration, timeout},
};

use super::{Controller, ControllerResources, bind_listener, config};

const AT: &str = "2030-01-01T00:00:00.000Z";
const CHAT: &str = "1787000000000021";
const CLAIMANT: &str = "GARCON_LEDGER_CUSTODY_CLAIMANT";
const LEDGER: &str = "GARCON_LEDGER_CUSTODY_LEDGER";
const OUTGOING: &str = "GARCON_LEDGER_CUSTODY_OUTGOING";
const WAIT: Duration = Duration::from_secs(30);
/// Outlives the shutdown phases that do not wait for ledger custody.
const SETTLE: Duration = Duration::from_secs(3);
/// One activity page. A reader held after it owns an open connection.
const PAGE_ROWS: usize = 256;

#[derive(Clone, Copy)]
enum Mode {
    DefaultManaged,
    ExplicitUnmanaged,
}

impl Mode {
    async fn start(self, root: &Path) -> Controller {
        let controller = match self {
            Self::DefaultManaged => Controller::start_without_local(config(root)).await,
            Self::ExplicitUnmanaged => {
                let mut resources = ControllerResources::default();
                resources.startup_observer.store_constructor =
                    Some(Box::new(TranscriptLedgerStore::new));
                Controller::start_with_resources(
                    config(root),
                    async |_| Ok(None),
                    resources,
                    std::rc::Rc::new(create_logger("server")),
                    bind_listener,
                )
                .await
            }
        }
        .unwrap();
        assert_eq!(
            controller
                .chats()
                .execution
                .start_commands
                .transcript_store
                .uses_managed_residency(),
            matches!(self, Self::DefaultManaged),
        );
        controller
    }

    fn not_drained(self) -> &'static str {
        match self {
            Self::DefaultManaged => "Managed ledger is not physically drained",
            Self::ExplicitUnmanaged => "Unmanaged ledger is not physically drained",
        }
    }
}

struct Ledger {
    workspace: PathBuf,
    file: PathBuf,
    view: TranscriptViewId,
}

#[derive(Debug)]
struct Decision {
    disposition: &'static str,
    /// Descriptors the outgoing controller still holds on its ledger.
    outgoing_ledger: usize,
}

#[tokio::test]
async fn shutdown_keeps_the_lease_while_a_cancelled_reader_is_live() {
    cancelled_reader(
        Mode::DefaultManaged,
        "shutdown_keeps_the_lease_while_a_cancelled_reader_is_live",
    )
    .await;
}

#[tokio::test]
async fn unmanaged_shutdown_keeps_the_lease_while_a_cancelled_reader_is_live() {
    cancelled_reader(
        Mode::ExplicitUnmanaged,
        "unmanaged_shutdown_keeps_the_lease_while_a_cancelled_reader_is_live",
    )
    .await;
}

async fn cancelled_reader(mode: Mode, name: &str) {
    LocalSet::new()
        .run_until(async {
            if let Some(workspace) = std::env::var_os(CLAIMANT) {
                claimant(Path::new(&workspace)).await;
                return;
            }
            let root = tempfile::tempdir().unwrap();
            let controller = mode.start(root.path()).await;
            let test = test_name(name);
            let ledger = Ledger::seed(&controller, paged_rows()).await;
            let store = controller
                .chats()
                .execution
                .start_commands
                .transcript_store
                .clone();
            let writer = ledger_descriptors(std::process::id(), &ledger.file);
            let read_outcome = || async {
                let _pin = if store.uses_managed_residency() {
                    let key = store.capture_chat_key(CHAT).unwrap();
                    Some(store.pin_installed(&key).unwrap())
                } else {
                    None
                };
                store.last_run_outcome(CHAT, &ledger.view).await
            };

            let (entered, held) = oneshot::channel();
            let (release, resume) = oneshot::channel();
            store.fault_next_activity_read(ActivityReadFault::HoldBetweenPages {
                entered,
                release: resume,
            });
            let mut read = Box::pin(read_outcome());
            timeout(WAIT, async {
                tokio::select! {
                    biased;
                    _ = &mut read => panic!("the reader settled before its page hold"),
                    _ = held => {}
                }
            })
            .await
            .expect("the read-only worker never reached its page hold");
            let live = ledger_descriptors(std::process::id(), &ledger.file);
            assert!(live > writer, "the held reader owns no descriptor");
            // A disconnected requester drops its future; the worker keeps its connection.
            drop(read);

            let mut queued = Box::pin(read_outcome());
            assert!(futures::poll!(queued.as_mut()).is_pending());
            let closed = controller.resources.closed.clone();
            let mut shutdown = tokio::task::spawn_local(controller.shutdown());
            let retired = timeout(WAIT, queued)
                .await
                .expect("shutdown never retired the queued reader")
                .unwrap_err();
            assert_eq!(retired.to_string(), "Ledger activity is closed");
            timeout(WAIT, async {
                while !closed.borrow().contains(&"tickets") {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("shutdown did not reach the phase before ledger retirement");
            let returned = match timeout(SETTLE, &mut shutdown).await {
                Ok(result) => Some(result.unwrap().map_err(|error| error.to_string())),
                Err(_) => None,
            };
            let decision = claim(&test, &ledger, PAGE_ROWS + 1).await;
            eprintln!(
                "READER_HELD claim={} shutdown_returned={returned:?} descriptors writer={writer} held={live} outgoing={}",
                decision.disposition, decision.outgoing_ledger
            );
            assert_eq!(
                decision.disposition,
                "in-use",
                "claimant {decision:?} reached the workspace while its read-only worker was live: \
                 shutdown returned {returned:?}, descriptors writer {writer}, held {live}"
            );

            release.send(()).unwrap();
            timeout(WAIT, shutdown)
                .await
                .expect("shutdown did not finish after the reader retired")
                .unwrap()
                .expect("shutdown failed after the reader retired");
            let retired = ledger_descriptors(std::process::id(), &ledger.file);
            let decision = claim(&test, &ledger, PAGE_ROWS + 1).await;
            eprintln!(
                "READER_RETIRED descriptors={retired} claim={} outgoing={}",
                decision.disposition, decision.outgoing_ledger
            );
            assert_eq!(
                retired,
                0,
                "shutdown left ledger descriptors open"
            );
            assert_eq!(
                (decision.disposition, decision.outgoing_ledger),
                ("acquired", 0),
                "the successor did not acquire the retired workspace"
            );
        })
        .await;
}

#[tokio::test]
async fn joined_flush_failure_releases_the_lease_to_a_successor_process() {
    joined_flush_failure(
        Mode::DefaultManaged,
        "joined_flush_failure_releases_the_lease_to_a_successor_process",
    )
    .await;
}

#[tokio::test]
async fn unmanaged_joined_flush_failure_releases_the_lease_to_a_successor_process() {
    joined_flush_failure(
        Mode::ExplicitUnmanaged,
        "unmanaged_joined_flush_failure_releases_the_lease_to_a_successor_process",
    )
    .await;
}

async fn joined_flush_failure(mode: Mode, name: &str) {
    LocalSet::new()
        .run_until(async {
            if let Some(workspace) = std::env::var_os(CLAIMANT) {
                claimant(Path::new(&workspace)).await;
                return;
            }
            let root = tempfile::tempdir().unwrap();
            let controller = mode.start(root.path()).await;
            let test = test_name(name);
            let ledger = Ledger::seed(&controller, vec![terminal()]).await;
            controller.chats().registry().flush().await.unwrap();

            // Fails the chat registry's shutdown flush once its write has joined.
            let rename = hold_rename(&ledger.workspace.join("chats.json"), 0);
            let shutdown = tokio::task::spawn_local(controller.shutdown());
            timeout(WAIT, rename.entered)
                .await
                .expect("shutdown never flushed the chat registry")
                .unwrap();
            rename
                .release
                .send(Err(io::Error::other("Synthetic chats.json rename failure")))
                .unwrap();
            let error = timeout(WAIT, shutdown).await.unwrap().unwrap().unwrap_err();
            assert!(error.to_string().contains("chats.json"), "{error}");
            assert!(
                !error.to_string().starts_with(mode.not_drained()),
                "a joined flush failure must not withhold the lease: {error}"
            );
            assert_eq!(
                ledger_descriptors(std::process::id(), &ledger.file),
                0,
                "the ledger stayed open after a failed flush"
            );
            let decision = claim(&test, &ledger, 1).await;
            assert_eq!(
                (decision.disposition, decision.outgoing_ledger),
                ("acquired", 0),
                "the successor did not acquire the workspace after a joined flush failure"
            );
        })
        .await;
}

#[tokio::test]
async fn refused_writer_close_withholds_the_lease_until_process_exit() {
    refused_close(
        Mode::DefaultManaged,
        "refused_writer_close_withholds_the_lease_until_process_exit",
    )
    .await;
}

#[tokio::test]
async fn unmanaged_refused_writer_close_withholds_the_lease_until_process_exit() {
    refused_close(
        Mode::ExplicitUnmanaged,
        "unmanaged_refused_writer_close_withholds_the_lease_until_process_exit",
    )
    .await;
}

async fn refused_close(mode: Mode, name: &str) {
    LocalSet::new()
        .run_until(async {
            if let Some(root) = std::env::var_os(OUTGOING) {
                outgoing(mode, Path::new(&root)).await;
                return;
            }
            let root = tempfile::tempdir().unwrap();
            let test = test_name(name);
            let mut child = Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg(test)
                .args(["--nocapture", "--test-threads=1"])
                .env(OUTGOING, root.path())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut input = child.stdin.take().unwrap();
            let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
            let reported = line_with(
                &mut output,
                "SHUTDOWN_RETURNED ",
                "the undrained controller's shutdown result",
            )
            .await;
            let workspace = std::fs::canonicalize(root.path().join("workspace")).unwrap();
            let file = workspace
                .join("transcript-ledgers")
                .join(CHAT)
                .join("ledger.sqlite");
            // This process is the successor. The undrained controller must refuse it.
            let held = ledger_descriptors(child.id().unwrap(), &file);
            let refused = matches!(
                acquire_workspace_lease(&workspace, without_retries()).await,
                Err(AcquireWorkspaceLeaseError::InUse(_))
            );
            eprintln!(
                "WRITER_REFUSED in_use={refused} outgoing_descriptors={held} reported={reported}"
            );
            assert!(
                refused,
                "a successor acquired the workspace while the undrained controller still held \
                 {held} ledger descriptors; its shutdown reported: {reported}"
            );
            assert!(child.try_wait().unwrap().is_none());
            assert!(held > 0, "the refused writer is no longer open");
            assert!(reported.starts_with(mode.not_drained()), "{reported}");
            assert!(reported.contains("unfinalized statements"), "{reported}");

            input.write_all(b"exit\n").await.unwrap();
            drop(input);
            let exit = timeout(WAIT, child.wait()).await.unwrap().unwrap();
            assert!(exit.success(), "{exit:?}");
            // The lock directory survives exit; takeover uses the shipping stale-holder rule.
            let lease = acquire_workspace_lease(
                &workspace,
                WorkspaceLeaseOptions {
                    stale_ms: Some(2_000),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let rows = reopen(&file);
            lease.release().await.unwrap();
            assert_eq!(rows, 1);
        })
        .await;
}

impl Ledger {
    async fn seed(controller: &Controller, rows: Vec<LedgerRowDraft>) -> Self {
        let workspace = controller.lease.workspace_dir().to_owned();
        let store = &controller.chats().execution.start_commands.transcript_store;
        let _pin = if store.uses_managed_residency() {
            let key = store.register_chat_key(CHAT).unwrap();
            Some(store.ensure_open_pinned(&key).await.unwrap())
        } else {
            None
        };
        let view = store
            .initialize_current_view(
                CHAT,
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &rows,
                },
            )
            .unwrap()
            .view_id;
        let file = workspace
            .join("transcript-ledgers")
            .join(CHAT)
            .join("ledger.sqlite");
        assert!(
            ledger_descriptors(std::process::id(), &file) > 0,
            "the seeded writer is open"
        );
        Self {
            workspace,
            file,
            view,
        }
    }
}

fn terminal() -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::RunEnded {
            outcome: RunOutcome::Finished,
            origin: RunOrigin::Provider,
            error: None,
        },
    }
}

/// A terminal row one page older than the newest row.
fn paged_rows() -> Vec<LedgerRowDraft> {
    let mut rows = vec![terminal()];
    rows.extend((0..PAGE_ROWS).map(|_| LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: "Synthetic notice".into(),
            detail: LedgerNoticeDetail::Other(serde_json::json!({}).into()),
        },
    }));
    rows
}

fn without_retries() -> WorkspaceLeaseOptions {
    WorkspaceLeaseOptions {
        retries: Some(0),
        ..Default::default()
    }
}

/// Rows a successor reads under its own lease.
fn reopen(file: &Path) -> i64 {
    let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let rows = db
        .query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
        .unwrap();
    db.close().unwrap();
    rows
}

/// Descriptors a process still holds on the directory of `file`.
fn ledger_descriptors(process: u32, file: &Path) -> usize {
    let directory = file.parent().unwrap();
    std::fs::read_dir(format!("/proc/{process}/fd"))
        .unwrap()
        .flatten()
        .filter_map(|entry| std::fs::read_link(entry.path()).ok())
        .filter(|target| target.starts_with(directory))
        .count()
}

fn test_name(test: &str) -> String {
    format!(
        "{}::{test}",
        module_path!()
            .strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
            .unwrap()
    )
}

async fn next_line<R: tokio::io::AsyncBufRead + Unpin>(
    lines: &mut tokio::io::Lines<R>,
    phase: &str,
) -> String {
    timeout(WAIT, lines.next_line())
        .await
        .unwrap_or_else(|_| panic!("timed out at {phase}"))
        .unwrap()
        .unwrap_or_else(|| panic!("EOF at {phase}"))
}

/// Reads until a line contains `prefix` and returns what follows. The test
/// harness prints the child's test name without a newline, so the child's
/// first line does not start at a line boundary.
async fn line_with<R: tokio::io::AsyncBufRead + Unpin>(
    lines: &mut tokio::io::Lines<R>,
    prefix: &str,
    phase: &str,
) -> String {
    timeout(WAIT, async {
        loop {
            let line = lines
                .next_line()
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("EOF before {phase}"));
            if let Some((_, rest)) = line.split_once(prefix) {
                break rest.to_owned();
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out before {phase}"))
}

/// A separate process acquires the workspace lease while this controller lives.
async fn claim(test: &str, ledger: &Ledger, rows: usize) -> Decision {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg(test)
        .args(["--nocapture", "--test-threads=1"])
        .env(CLAIMANT, &ledger.workspace)
        .env(LEDGER, &ledger.file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let claimant = child.id().unwrap();
    let mut input = child.stdin.take().unwrap();
    input
        .write_all(format!("{}\n", std::process::id()).as_bytes())
        .await
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let decision = line_with(&mut output, "CLAIM ", "a lease decision").await;
    let fields: Vec<_> = decision.split_whitespace().collect();
    let disposition = match fields[0] {
        "acquired" => "acquired",
        "in-use" => "in-use",
        other => panic!("unknown lease disposition {other}"),
    };
    assert_eq!(fields[1], claimant.to_string(), "{decision}");
    assert_eq!(fields[2], std::process::id().to_string(), "{decision}");
    let outgoing_ledger: usize = fields[3].parse().unwrap();
    if disposition == "acquired" {
        let reopened = line_with(&mut output, "REOPENED ", "the successor's reopen").await;
        assert_eq!(reopened.parse::<usize>().unwrap(), rows);
        input.write_all(b"release\n").await.unwrap();
        line_with(&mut output, "CLAIMANT_RELEASED", "the claimant's release").await;
    }
    drop(input);
    let exit = timeout(WAIT, child.wait()).await.unwrap().unwrap();
    assert!(exit.success(), "claimant exited {exit:?}");
    Decision {
        disposition,
        outgoing_ledger,
    }
}

async fn claimant(workspace: &Path) {
    let file = PathBuf::from(std::env::var_os(LEDGER).unwrap());
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let outgoing = next_line(&mut input, "outgoing pid")
        .await
        .parse::<u32>()
        .unwrap();
    assert_ne!(
        std::process::id(),
        outgoing,
        "the claimant must be a separate process"
    );
    let lease = match acquire_workspace_lease(workspace, without_retries()).await {
        Ok(lease) => Some(lease),
        Err(AcquireWorkspaceLeaseError::InUse(_)) => None,
        Err(error) => panic!("claimant lease error: {error}"),
    };
    let status = tokio::fs::read_to_string(format!("/proc/{outgoing}/status"))
        .await
        .expect("the outgoing controller exited before the claimant decision");
    let state = status
        .lines()
        .find(|line| line.starts_with("State:"))
        .unwrap();
    assert!(
        !state.contains("zombie") && !state.contains("dead"),
        "the outgoing controller is not alive: {state}"
    );
    let held = ledger_descriptors(outgoing, &file);
    println!(
        "CLAIM {} {} {outgoing} {held}",
        if lease.is_some() {
            "acquired"
        } else {
            "in-use"
        },
        std::process::id()
    );
    io::stdout().flush().unwrap();
    if let Some(lease) = lease {
        println!("REOPENED {}", reopen(&file));
        io::stdout().flush().unwrap();
        assert_eq!(next_line(&mut input, "claimant release").await, "release");
        lease.release().await.unwrap();
        println!("CLAIMANT_RELEASED");
        io::stdout().flush().unwrap();
    }
}

/// The undrained outgoing controller. Its refused writer must keep the lease
/// until this process exits.
async fn outgoing(mode: Mode, root: &Path) {
    let controller = mode.start(root).await;
    Ledger::seed(&controller, vec![terminal()]).await;
    let store = controller
        .chats()
        .execution
        .start_commands
        .transcript_store
        .clone();
    // An unfinalized statement makes SQLite refuse the writer's close.
    let _statement = {
        let _pin = if store.uses_managed_residency() {
            let key = store.capture_chat_key(CHAT).unwrap();
            Some(store.probe_existing_pinned(&key).await.unwrap().unwrap())
        } else {
            None
        };
        store.hold_writer_statement_for_test(CHAT).unwrap()
    };
    let error = controller.shutdown().await.unwrap_err();
    println!("SHUTDOWN_RETURNED {error}");
    io::stdout().flush().unwrap();
    assert_eq!(
        next_line(&mut BufReader::new(tokio::io::stdin()).lines(), "exit").await,
        "exit"
    );
    std::process::exit(0);
}
