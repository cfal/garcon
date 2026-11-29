//! Ports `server/controller/settings/generation-limits.ts`.

use std::{cell::Cell, error::Error, rc::Rc, time::Duration};

use garcon_base::errors::{NamedError, error_metadata};
use tokio::{
    task::{JoinHandle, spawn_local},
    time::{Instant, sleep_until},
};
use tokio_util::sync::CancellationToken;

pub const GENERATION_PROVIDER_TIMEOUT_MS: u64 = 110_000;

pub struct GenerationRequestSignal {
    token: CancellationToken,
    timed_out: Rc<Cell<bool>>,
    timer: Option<JoinHandle<()>>,
}

impl GenerationRequestSignal {
    pub(crate) fn without_timeout(external: &CancellationToken) -> Self {
        Self {
            token: external.clone(),
            timed_out: Rc::new(Cell::new(false)),
            timer: None,
        }
    }

    pub fn token(&self) -> &CancellationToken {
        &self.token
    }

    pub fn abort_error(&self) -> Box<dyn Error> {
        if self.timed_out.get() {
            Box::new(NamedError {
                name: "TimeoutError".into(),
                message: "The operation timed out.".into(),
                code: None,
            })
        } else {
            abort_error()
        }
    }

    pub fn check(&self) -> Result<(), Box<dyn Error>> {
        if self.token.is_cancelled() {
            return Err(self.abort_error());
        }
        Ok(())
    }
}

impl Drop for GenerationRequestSignal {
    fn drop(&mut self) {
        if let Some(timer) = &self.timer {
            timer.abort();
        }
    }
}

pub fn create_generation_request_signal(
    external: Option<&CancellationToken>,
    timeout_ms: u64,
) -> GenerationRequestSignal {
    let token = external.map_or_else(CancellationToken::new, CancellationToken::child_token);
    let timed_out = Rc::new(Cell::new(false));
    let timer = if token.is_cancelled() {
        None
    } else {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let signal = token.clone();
        let timed_out = timed_out.clone();
        Some(spawn_local(async move {
            tokio::select! {
                biased;
                _ = signal.cancelled() => {}
                _ = sleep_until(deadline) => {
                    timed_out.set(true);
                    signal.cancel();
                }
            }
        }))
    };
    GenerationRequestSignal {
        token,
        timed_out,
        timer,
    }
}

pub(crate) fn abort_error() -> Box<dyn Error> {
    Box::new(NamedError {
        name: "AbortError".into(),
        message: "The operation was aborted.".into(),
        code: None,
    })
}

pub fn is_generation_timeout_error(error: &(dyn Error + 'static)) -> bool {
    let mut current = Some(error);
    for _ in 0..5 {
        let Some(error) = current else {
            return false;
        };
        let metadata = error_metadata(error);
        if metadata.name.eq_ignore_ascii_case("aborterror")
            || metadata.name.eq_ignore_ascii_case("timeouterror")
            || metadata.code.is_some_and(|code| {
                [
                    "ETIMEDOUT",
                    "UND_ERR_CONNECT_TIMEOUT",
                    "UND_ERR_HEADERS_TIMEOUT",
                    "UND_ERR_BODY_TIMEOUT",
                ]
                .iter()
                .any(|value| value.eq_ignore_ascii_case(code))
            })
        {
            return true;
        }
        current = error.source();
    }
    false
}
