mod direct;
mod existing_readers;
mod handoff_full;
mod held;
mod lease_admission;
mod lifecycle_report;
mod physical_lifecycle;
mod sqlite_observer;
mod warm;
mod wire;

use std::{
    io::Read,
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::Instant,
};

use garcon_base::log::Logger;
use garcon_ledger::storage_gate::Recorder;
use sha2::{Digest, Sha256};

use super::*;
use wire::Client;

const SEED: u64 = 17329;
const HEALTHY_CHAT: &str = "1111111111111112";
const SOCKET_TIMEOUT: Duration = Duration::from_secs(5);
const HOLD: Duration = Duration::from_millis(1200);
const TICK: Duration = Duration::from_millis(50);

#[derive(Default, Clone)]
struct Logs(Arc<Mutex<Vec<(Instant, String)>>>);

impl Logger for Logs {
    fn debug(&self, _: &str) {}
    fn info(&self, _: &str) {}
    fn warn(&self, message: &str) {
        if message.starts_with("Event loop stalled") {
            eprintln!("{message}");
            self.0
                .lock()
                .unwrap()
                .push((Instant::now(), message.into()));
        }
    }
    fn error(&self, message: &str) {
        eprintln!("{message}");
    }
}

struct Gate<'a> {
    controller: &'a Controller,
    root: &'a Path,
    store: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    recorder: &'static Recorder,
    client: Client,
    logs: Logs,
}

impl Gate<'_> {
    fn database(&self, chat: &str) -> PathBuf {
        self.root
            .join("workspace")
            .join("transcript-ledgers")
            .join(chat)
            .join("ledger.sqlite")
    }

    async fn seed(&self, chat: &str) -> TranscriptViewId {
        let mut entry = NewChatRegistryEntry::new(
            ChatId::parse_str(chat).unwrap(),
            AGENT.into(),
            MODEL.into(),
            self.root.to_str().unwrap().into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        );
        let established = session();
        entry.entry.agent_session_id = Some(established.agent_session_id.clone());
        entry.entry.native_session = established.native_session.clone();
        entry
            .entry
            .agent_settings_by_id
            .insert(AGENT.into(), settings());
        entry.entry.agent_ownership_epoch = "synthetic-epoch".into();
        let registry = self.controller.chats().registry();
        registry.add_chat(entry).unwrap();
        registry.flush().await.unwrap();
        self.store
            .initialize_current_view(
                chat,
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[LedgerRowDraft {
                        at: AT.into(),
                        provider_meta: None,
                        data: LedgerRowData::Session {
                            detail: established,
                        },
                    }],
                },
            )
            .unwrap()
            .view_id
    }
}

async fn on_driver<T: Send + 'static>(
    work: impl std::future::Future<Output = T> + Send + 'static,
) -> T {
    let (finished, result) = oneshot::channel();
    let driver = thread::spawn(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(work)
        }));
        let _ = finished.send(outcome);
    });
    let result = result
        .await
        .expect("storage gate client thread disappeared");
    driver.join().unwrap();
    match result {
        Ok(value) => value,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

fn summary(durations: impl IntoIterator<Item = Option<u64>>) -> Value {
    let all: Vec<_> = durations.into_iter().collect();
    let mut completed: Vec<_> = all.iter().flatten().copied().collect();
    completed.sort_unstable();
    let q = |percent: usize| {
        completed
            .get((all.len() * percent).div_ceil(1000).saturating_sub(1))
            .copied()
    };
    json!({
        "samples": all.len(), "timeouts": all.len() - completed.len(),
        "p50Us": q(500), "p95Us": q(950), "p99Us": q(990), "p999Us": q(999),
        "maxUs": (completed.len() == all.len()).then(|| completed.last().copied()).flatten(),
        "maxCompletedUs": completed.last(),
    })
}

#[test]
fn tail_quantiles_keep_unfinished_probes_in_the_sample_count() {
    let result = summary((1..=100).map(|value| (value <= 98).then_some(value)));
    assert_eq!(result["samples"], 100);
    assert_eq!(result["timeouts"], 2);
    assert_eq!(result["p95Us"], 95);
    assert!(result["p99Us"].is_null());
    assert!(result["maxUs"].is_null());
    assert_eq!(result["maxCompletedUs"], 98);
}

fn command(program: &str, args: &[&str]) -> String {
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{program} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn binary_digest() -> String {
    let path = std::env::current_exe().unwrap();
    let mut file = std::fs::File::open(&path).unwrap();
    let mut hash = Sha256::new();
    let mut chunk = vec![0_u8; 64 * 1024];
    loop {
        let size = file.read(&mut chunk).unwrap();
        if size == 0 {
            break;
        }
        hash.update(&chunk[..size]);
    }
    format!("{:x}", hash.finalize())
}

fn metadata(root: &Path) -> Value {
    let libc = if cfg!(target_env = "musl") {
        "musl"
    } else if cfg!(target_os = "linux") {
        "glibc"
    } else {
        "windows-crt"
    };
    json!({
        "commitSha": command("git", &["rev-parse", "HEAD"]),
        "binarySha256": binary_digest(),
        "binaryKind": "garcon-controller --lib test harness",
        "os": std::env::consts::OS, "arch": std::env::consts::ARCH, "libc": libc,
        "allocator": "system",
        "runnerImage": std::env::var("ImageOS").ok(),
        "runnerImageVersion": std::env::var("ImageVersion").ok(),
        "cpus": thread::available_parallelism().unwrap().get(),
        "sqlite": rusqlite::version(), "rust": command("rustc", &["--version"]),
        "seed": SEED, "milestone": std::env::var("GARCON_GATE_MILESTONE").unwrap_or_else(|_| "pre-owner-cutover".into()),
        "tempVolume": root.components().next().unwrap().as_os_str().to_string_lossy(),
        "filesystem": std::env::var("GARCON_GATE_FILESYSTEM").ok(),
        "sqliteDurability": "WAL/NORMAL",
    })
}

#[tokio::test]
#[ignore = "opt-in comparative storage baseline"]
async fn captures_storage_decision_gate() {
    let output = std::env::var_os("GARCON_GATE_OUTPUT")
        .expect("set GARCON_GATE_OUTPUT to the JSON artifact path");
    let root = tempfile::tempdir().unwrap();
    let diagnostic = std::env::var("GARCON_GATE_APPEND_WAL_TRACE").as_deref() == Ok("1");
    let mut artifact = json!({
        "schemaVersion": 1, "releaseBoundary": "before-unlock", "extendedServingGate": !diagnostic,
        "appendCheckpointDiagnostic": diagnostic, "metadata": metadata(root.path()), "held_io": [],
        "warm_latency": [], "warm_read": null, "memory": null,
    });
    let write = |value: &Value| {
        std::fs::write(&output, serde_json::to_vec_pretty(value).unwrap()).unwrap();
    };
    let recorder = Recorder::install();
    artifact["inlineControl"] = json!(null);
    write(&artifact);
    let result = std::panic::AssertUnwindSafe(LocalSet::new().run_until(async {
        let _loop_marker = recorder.mark_controller_loop();
        let logs = Logs::default();
        let mut config = config(root.path());
        config.project_base_path = root.path().to_str().unwrap().into();
        let target = Rc::new(Provider::default());
        let local = Local::new(
            config.project_base_path.clone(),
            &Rc::new(Provider::default()),
        )
        .with_agent(&target, "codex");
        let controller = Controller::start_with_resources(
            config,
            async move |_| Ok(Some(Rc::new(local) as Rc<dyn ExecutionRuntimeApi>)),
            ControllerResources::default(),
            Rc::new(logs.clone()),
            bind_listener,
        )
        .await
        .unwrap();
        let commands = &controller.chats().execution.start_commands;
        let client = Client::register(controller.address).await;
        let gate = Gate {
            controller: &controller,
            root: root.path(),
            client,
            logs,
            recorder,
            store: commands.transcript_store.clone(),
            ledger: commands.transcript_service.clone(),
        };
        let view = gate.seed(HEALTHY_CHAT).await;
        artifact["healthyProbe"] = json!({"chatId": HEALTHY_CHAT, "viewId": view.as_str()});
        let idle = warm::idle(&gate, view.as_str()).await;
        if diagnostic {
            recorder.observe_appends(sqlite_observer::append_receipt);
        }
        held::run(&gate, view.as_str(), diagnostic, |trial| {
            artifact["held_io"].as_array_mut().unwrap().push(trial);
            write(&artifact);
        })
        .await;
        artifact["held_io_summary"] = held::summarize(&artifact["held_io"]);
        write(&artifact);
        if diagnostic {
            controller.shutdown().await.unwrap();
            return;
        }
        let (read, loaded) = warm::run(&gate, |round| {
            artifact["warm_latency"].as_array_mut().unwrap().push(round);
            write(&artifact);
        })
        .await;
        artifact["warm_read"] = read;
        artifact["memory"] = json!({
            "unit": "bytes", "scope": "controller and loopback driver in one test process",
            "idleAfterWarmup": idle, "loadedAt64Sockets": loaded,
            "loadedPeakRssBytes": loaded.iter().map(|cell| cell.peak_rss_bytes).max().unwrap(),
        });
        controller.shutdown().await.unwrap();
    }))
    .catch_unwind()
    .await;
    artifact["sqliteThreads"] = json!(recorder.sqlite_threads());
    artifact["complete"] = json!(result.is_ok());
    if let Err(ref panic) = result {
        artifact["error"] = json!(
            panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("storage gate panicked")
        );
    }
    write(&artifact);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn elapsed_us(duration: Duration) -> u64 {
    duration.as_micros().try_into().unwrap()
}
