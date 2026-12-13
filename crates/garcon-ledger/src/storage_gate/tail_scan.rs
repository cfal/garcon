use std::{sync::Weak, time::Instant};

use tokio::sync::oneshot;

use super::{State, TailScanPage};

pub struct TailScanEntry {
    pub at: Instant,
    pub page: TailScanPage,
}

pub struct TailScanContinuation {
    pub page: TailScanPage,
    pub resumed: Instant,
    pub next_page_entered: Instant,
    pub next_page_after_ordinal: u64,
}

#[must_use = "dropping the release sender lets the scan continue"]
pub struct TailScanObservation {
    pub entered: oneshot::Receiver<TailScanEntry>,
    pub release: Option<oneshot::Sender<()>>,
    pub continued: oneshot::Receiver<TailScanContinuation>,
}

pub(crate) struct TailScanObserver {
    pub(super) chat_id: String,
    state: Weak<State>,
    entered: Option<oneshot::Sender<TailScanEntry>>,
    release: Option<oneshot::Receiver<()>>,
    continued: Option<oneshot::Sender<TailScanContinuation>>,
    page: Option<TailScanPage>,
    resumed: Option<Instant>,
}

impl TailScanObserver {
    pub(super) fn new(
        chat_id: &str,
        held: bool,
        state: Weak<State>,
    ) -> (Self, TailScanObservation) {
        let (send_entered, entered) = oneshot::channel();
        let (send_continued, continued) = oneshot::channel();
        let (release, wait) = if held {
            let (release, wait) = oneshot::channel();
            (Some(release), Some(wait))
        } else {
            (None, None)
        };
        (
            Self {
                chat_id: chat_id.into(),
                state,
                entered: Some(send_entered),
                release: wait,
                continued: Some(send_continued),
                page: None,
                resumed: None,
            },
            TailScanObservation {
                entered,
                release,
                continued,
            },
        )
    }

    pub(super) fn is_armed(&self) -> bool {
        self.entered
            .as_ref()
            .is_some_and(|entry| !entry.is_closed())
    }
}

impl TailScanObserver {
    pub(crate) fn start_page(&mut self, after: u64) -> Option<(Instant, bool)> {
        let now = Instant::now();
        if let Some(resumed) = self.resumed.take()
            && let Some(page) = self.page.take()
            && let Some(continued) = self.continued.take()
        {
            let _ = continued.send(TailScanContinuation {
                page,
                resumed,
                next_page_entered: now,
                next_page_after_ordinal: after,
            });
        }
        self.entered.is_some().then(|| {
            (
                now,
                self.state.upgrade().is_some_and(|state| state.on_loop()),
            )
        })
    }

    pub(crate) async fn between_pages(&mut self, page: TailScanPage) {
        if let Some(entered) = self.entered.take() {
            self.page = Some(page);
            let _ = entered.send(TailScanEntry {
                at: Instant::now(),
                page,
            });
            if let Some(release) = self.release.take() {
                let _ = release.await;
            }
        }
    }

    pub(crate) fn resumed_after_yield(&mut self) {
        if self.page.is_some() {
            self.resumed = Some(Instant::now());
        }
    }
}
