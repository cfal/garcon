use std::{cell::Cell, error::Error};

use garcon_interface::{execution::AgentExecutionAdmission, resources::ExecutorResult};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub(super) struct Admission {
    pub signal: CancellationToken,
    reason: String,
    signal_reads: Cell<u32>,
    pub second_signal_read: Notify,
}

impl Admission {
    pub(crate) fn new(reason: &str) -> Self {
        Self {
            signal: CancellationToken::new(),
            reason: reason.into(),
            signal_reads: Cell::new(0),
            second_signal_read: Notify::new(),
        }
    }
}

#[async_trait::async_trait(?Send)]
impl AgentExecutionAdmission for Admission {
    fn signal(&self) -> &CancellationToken {
        let reads = self.signal_reads.get() + 1;
        self.signal_reads.set(reads);
        if reads == 2 {
            self.second_signal_read.notify_one();
        }
        &self.signal
    }

    fn abort_reason(&self) -> Option<String> {
        self.signal.is_cancelled().then(|| self.reason.clone())
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        panic!("cancelled execution must not activate")
    }
}

pub(super) fn cancellation_cases() -> [(&'static str, Value); 3] {
    [
        "Turn interrupted by the user",
        "Turn interrupted because the server is shutting down",
        "Turn interrupted because the chat was deleted",
    ]
    .map(|reason| {
        (
            reason,
            json!({"error": reason, "errorCode": "INTERNAL_ERROR"}),
        )
    })
}

pub(super) fn assert_matches_receipt(error: &(dyn Error + 'static), receipt: &Value) {
    assert_eq!(error.to_string(), receipt["error"].as_str().unwrap());
}
