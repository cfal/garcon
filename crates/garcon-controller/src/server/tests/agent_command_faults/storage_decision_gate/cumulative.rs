use super::{
    held::{TrialVariant, run_cell},
    lease_admission::remote::{DialDirection, arm_remote},
    lifecycle_report::LifecycleCapture,
    physical_lifecycle::{self as physical, collector},
    *,
};

const STOPS: &[&str] = &[
    "open-probe",
    "bounded-readers",
    "cache-transfer",
    "callback-admission",
    "existing-only-readers",
    "physical-close",
    "delete-shutdown",
    "handoff-checkpoint",
    "bulk-staging",
];

const CELLS: &[&str] = &[
    "warm_writer",
    "Cold open / probe",
    "last_run_outcome",
    "rows_after",
    "Checkout, pins and view mirror",
    "Lease and synchronous callback admission",
    existing_readers::CELL,
    "Idle eviction",
    "Explicit last close",
    "Delete and recreate",
    "Handoff FULL",
    "Bulk staging",
];

fn validate_selection(stops: &str, inline: &str) -> Result<(), &'static str> {
    if stops != "all" {
        let requested: Vec<_> = stops.split(',').collect();
        if requested.len() != STOPS.len() || !STOPS.iter().all(|stop| requested.contains(stop)) {
            return Err(
                "GARCON_GATE_LIFECYCLE_STOPS must be 'all' or all nine stops exactly once; mixed-stop capture needs legacy inline baselines and is not supported",
            );
        }
    }
    if !inline.is_empty()
        && (!CELLS.contains(&inline) || matches!(inline, "warm_writer" | "rows_after"))
    {
        return Err(
            "GARCON_GATE_LIFECYCLE_INLINE_CONTROL must name one integrated inline control cell",
        );
    }
    Ok(())
}

pub(super) async fn capture_gate() {
    let stops = std::env::var("GARCON_GATE_LIFECYCLE_STOPS")
        .expect("set GARCON_GATE_LIFECYCLE_STOPS to all");
    let inline = match std::env::var("GARCON_GATE_LIFECYCLE_INLINE_CONTROL") {
        Ok(control) => control,
        Err(std::env::VarError::NotPresent) => String::new(),
        Err(error) => panic!("invalid GARCON_GATE_LIFECYCLE_INLINE_CONTROL: {error}"),
    };
    validate_selection(&stops, &inline).unwrap_or_else(|reason| panic!("{reason}"));
    let peer =
        PathBuf::from(std::env::var_os("GARCON_GATE_CALLBACK_PEER_EXE").expect(
            "set GARCON_GATE_CALLBACK_PEER_EXE to the native remote_client test executable",
        ));
    assert!(
        peer.is_absolute() && peer.is_file(),
        "GARCON_GATE_CALLBACK_PEER_EXE must name an absolute executable file: {}",
        peer.display(),
    );
    let output = std::env::var_os("GARCON_GATE_OUTPUT")
        .expect("set GARCON_GATE_OUTPUT to the JSON artifact path");
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let recorder = Recorder::install();
            let marker = recorder.mark_controller_loop();
            let logs = Logs::default();
            let provider = Rc::new(Provider::default());
            let controller = physical::start_managed_with_provider(
                root.path(),
                1,
                logs.clone(),
                &provider,
                |local| local,
            )
            .await;
            let measured = std::panic::AssertUnwindSafe(async {
                let mut gate = physical::serving_gate(&controller, root.path()).await;
                gate.logs = logs;
                let healthy = gate.seed(HEALTHY_CHAT).await;
                let mut capture = LifecycleCapture::new(&gate, healthy.as_str(), output.into());
                capture
                    .capture_warm_measurements(&gate, healthy.as_str())
                    .await;
                capture_cells(&gate, &healthy, &provider, &peer, &mut capture).await;
                capture
            })
            .catch_unwind()
            .await;
            let shutdown = controller.shutdown().await;
            let mut capture = match measured {
                Ok(capture) => {
                    shutdown.unwrap();
                    capture
                }
                Err(panic) => {
                    if let Err(error) = shutdown {
                        eprintln!("controller shutdown after capture failure: {error}");
                    }
                    std::panic::resume_unwind(panic);
                }
            };
            drop(marker);
            physical::capture_shutdown(|evidence| capture.save_shutdown(evidence)).await;
            capture.finish(CELLS);
        })
        .await;
}

async fn capture_cells(
    gate: &Gate<'_>,
    healthy: &TranscriptViewId,
    provider: &Rc<Provider>,
    peer: &Path,
    capture: &mut LifecycleCapture,
) {
    // The one-entry idle cache creates pressure on A, not on the warm probe chat.
    let key = gate.store.capture_chat_key(HEALTHY_CHAT).unwrap();
    let _probe_pin = gate
        .store
        .probe_existing_pinned(&key)
        .await
        .unwrap()
        .unwrap();
    let view = healthy.as_str();
    stock_warm_writer::capture(gate, view, capture).await;
    open_cache::capture_cold_open(gate, healthy, capture).await;
    bounded_readers::capture_last_run_outcome(gate, view, capture).await;
    bounded_readers::capture_rows_after(gate, view, capture).await;
    open_cache::capture_checkout(gate, healthy, capture).await;
    capture_callbacks(gate, view, provider, peer, capture).await;
    existing_readers::capture(gate, healthy, capture).await;
    collector::idle_eviction(gate, view, |trial| capture.save_trial(trial)).await;
    collector::explicit_last_close(gate, view, |trial| capture.save_trial(trial)).await;
    collector::delete_and_recreate(gate, view, |trial| capture.save_trial(trial)).await;
    handoff_full::capture_full_cell(gate, view, |trial| capture.save_trial(trial)).await;
    bulk_staging::capture_bulk_staging(gate, view, provider, capture).await;
}

const LOCAL: TrialVariant = TrialVariant {
    name: "local",
    inline_control: true,
};
const REMOTE: TrialVariant = TrialVariant {
    name: "remote",
    inline_control: true,
};
// Each three-trial group includes both dial directions and Local.
const CALLBACKS: &[TrialVariant] = &[REMOTE, LOCAL, REMOTE];

fn dial_direction(trial: u64) -> (DialDirection, &'static str) {
    match trial % 3 {
        1 => (DialDirection::ControllerDials, "controller-dials"),
        0 => (DialDirection::WorkerDials, "worker-dials"),
        _ => unreachable!("Local trial has no dial direction"),
    }
}

async fn capture_callbacks(
    gate: &Gate<'_>,
    healthy: &str,
    provider: &Rc<Provider>,
    peer: &Path,
    capture: &mut LifecycleCapture,
) {
    let cold = gate.seed(lease_admission::COLD).await;
    run_cell(
        gate,
        healthy,
        lease_admission::LEASE_CELL,
        CALLBACKS,
        async |spec| match spec.variant {
            Some("local") => lease_admission::arm_local(gate, provider.clone(), &cold, spec).await,
            Some("remote") => {
                arm_remote(
                    gate,
                    peer,
                    dial_direction(spec.number as u64).0,
                    &cold,
                    spec,
                )
                .await
            }
            _ => unreachable!("unknown callback variant"),
        },
        |mut trial| {
            if trial["variant"] == "remote" {
                trial["dialDirection"] = json!(dial_direction(trial["trial"].as_u64().unwrap()).1);
            }
            capture.save_trial(trial);
        },
    )
    .await;
}

#[test]
fn lifecycle_selection_requires_all_stops_and_one_supported_control() {
    assert_eq!(validate_selection("all", ""), Ok(()));
    assert_eq!(
        validate_selection(
            &STOPS.iter().rev().copied().collect::<Vec<_>>().join(","),
            "Handoff FULL"
        ),
        Ok(())
    );
    for incomplete in ["", "open-probe", "all,physical-close"] {
        assert!(validate_selection(incomplete, "").is_err());
    }
    let duplicate = STOPS[1..].join(",") + ",physical-close";
    assert!(validate_selection(&duplicate, "").is_err());
    for invalid in [
        "unexpected",
        "warm_writer",
        "rows_after",
        "Idle eviction,Handoff FULL",
    ] {
        assert!(validate_selection("all", invalid).is_err());
    }
}
