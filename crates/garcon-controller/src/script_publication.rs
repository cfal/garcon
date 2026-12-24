use std::{ops::ControlFlow, rc::Rc};

use futures::FutureExt;
use garcon_base::keyed_lock::KeyedLock;
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::{
    contracts::TranscriptViewId,
    store::{LedgerAdmissionError, LedgerKey, PinInstalledError, TranscriptLedgerStore},
};
use tokio_util::sync::CancellationToken;

const MAX_WRITER_PROBES: usize = 2;

pub(crate) struct ScriptPublication<'a> {
    pub lock: &'a KeyedLock,
    pub store: &'a Rc<TranscriptLedgerStore>,
    pub key: &'a LedgerKey,
    pub view: &'a TranscriptViewId,
    pub signal: &'a CancellationToken,
    pub shutdown: &'a CancellationToken,
}

impl ScriptPublication<'_> {
    fn attempt<T, F: FnOnce() -> ExecutorResult<T>>(
        &self,
        current: &impl Fn() -> bool,
        append: F,
        probes: usize,
    ) -> ControlFlow<ExecutorResult<Option<T>>, F> {
        if !current() {
            return ControlFlow::Break(Ok(None));
        }
        let pin = match self.store.pin_installed(self.key) {
            Ok(pin) => pin,
            Err(PinInstalledError::Admission(
                LedgerAdmissionError::NotInstalled | LedgerAdmissionError::CheckoutBusy,
            )) if probes < MAX_WRITER_PROBES => return ControlFlow::Continue(append),
            Err(error) => return ControlFlow::Break(Err(error.into())),
        };
        match self.store.current_view_for_pin(self.key, &pin) {
            Ok(Some(view)) if &view.view_id == self.view => ControlFlow::Break(append().map(Some)),
            Ok(_) => ControlFlow::Break(Ok(None)),
            Err(error) => ControlFlow::Break(Err(error.into())),
        }
    }

    pub(crate) fn publish_now<T>(
        &self,
        current: impl Fn() -> bool,
        append: impl FnOnce() -> ExecutorResult<T>,
    ) -> ExecutorResult<Option<T>> {
        let mutation_key = format!("chat:{}", self.key.chat_id());
        let attempt = self.lock.run_exclusive(
            &mutation_key,
            || std::future::ready(self.attempt(&current, append, 0)),
            Some(self.shutdown),
        );
        match attempt.now_or_never() {
            Some(Ok(ControlFlow::Break(result))) => result,
            _ => Ok(None),
        }
    }

    pub(crate) async fn publish<T>(
        &self,
        current: impl Fn() -> bool,
        mut append: impl FnOnce() -> ExecutorResult<T>,
    ) -> ExecutorResult<Option<T>> {
        let mutation_key = format!("chat:{}", self.key.chat_id());
        let mut probes = 0;
        loop {
            let publish = || std::future::ready(self.attempt(&current, append, probes));
            append = match self
                .lock
                .run_exclusive_until(
                    &mutation_key,
                    publish,
                    Some(self.signal),
                    Some(self.shutdown),
                )
                .await
            {
                Ok(ControlFlow::Continue(retry)) => retry,
                Ok(ControlFlow::Break(result)) => return result,
                Err(_) => return Ok(None),
            };
            probes += 1;
            tokio::select! {
                biased;
                () = self.signal.cancelled() => return Ok(None),
                () = self.shutdown.cancelled() => return Ok(None),
                result = self.store.probe_existing_pinned(self.key) => match result? {
                    Some(pin) => drop(pin),
                    None => return Ok(None),
                }
            }
        }
    }
}
