use std::{hint::black_box, sync::atomic::Ordering::Relaxed};

use monty_types::{BASELINE_MEMORY, LIVE_MEMORY};

fn counters() -> (usize, usize) {
    (LIVE_MEMORY.load(Relaxed), BASELINE_MEMORY.load(Relaxed))
}

fn main() {
    garcon_monty_worker::dispatch();

    assert!(
        !std::env::args_os()
            .skip(1)
            .any(|arg| arg == garcon_eval_client::WORKER_ARG)
    );
    let initial = counters();
    assert_eq!(initial.1, usize::MAX);

    let mut bytes = black_box(vec![1_u8; 4096]);
    assert_eq!(counters(), initial);
    let zeroed = black_box(vec![0_u8; 8192]);
    assert_eq!(counters(), initial);
    bytes.reserve_exact(16384);
    black_box(&bytes);
    assert_eq!(counters(), initial);
    bytes.shrink_to_fit();
    black_box(&bytes);
    assert_eq!(counters(), initial);
    drop(bytes);
    assert_eq!(counters(), initial);
    drop(zeroed);
    assert_eq!(counters(), initial);

    assert!(garcon_eval_client::probe());
    assert_eq!(counters(), initial);
}
