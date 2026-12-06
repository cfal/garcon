use std::time::Instant;

use tokio::sync::oneshot;

use super::CONTROLLER_LOOP;

#[derive(Clone, Copy)]
pub struct TailScanPage {
    pub started: Instant,
    pub completed: Instant,
    pub entered_on_loop: bool,
    pub rows: usize,
    pub after_ordinal: u64,
    pub last_ordinal: u64,
    pub through_ordinal: u64,
}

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
    pub chat_id: String,
    entered: Option<oneshot::Sender<TailScanEntry>>,
    release: Option<oneshot::Receiver<()>>,
    continued: Option<oneshot::Sender<TailScanContinuation>>,
    page: Option<TailScanPage>,
    resumed: Option<Instant>,
}

impl TailScanObserver {
    pub(crate) fn new(chat_id: &str, held: bool) -> (Self, TailScanObservation) {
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

    pub(crate) fn is_armed(&self) -> bool {
        self.entered
            .as_ref()
            .is_some_and(|entry| !entry.is_closed())
    }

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
        self.entered.is_some().then(|| (now, CONTROLLER_LOOP.get()))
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
