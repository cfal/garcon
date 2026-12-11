use std::{
    cell::Cell,
    ffi::{OsStr, OsString},
    marker::PhantomData,
    path::Path,
    rc::Rc,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::Reached;

thread_local! {
    static ARMED: Cell<Option<(&'static str, usize)>> = const { Cell::new(None) };
}

#[must_use = "keep the fault armed through the operation under test"]
pub struct FaultArmGuard {
    previous: Option<(&'static str, usize)>,
    thread_local: PhantomData<Rc<()>>,
}

impl Drop for FaultArmGuard {
    fn drop(&mut self) {
        ARMED.set(self.previous);
    }
}

pub fn arm_once(site: &'static str) -> FaultArmGuard {
    arm_times(site, 1)
}

pub fn arm_times(site: &'static str, times: usize) -> FaultArmGuard {
    FaultArmGuard {
        previous: ARMED.replace(Some((site, times))),
        thread_local: PhantomData,
    }
}

pub fn maybe_panic(site: &'static str) {
    let armed = ARMED.with(|armed| {
        let (target, remaining) = armed.get()?;
        if target != site {
            return None;
        }
        armed.set(Some((target, remaining.saturating_sub(1))));
        Some(remaining > 0)
    });
    if armed.unwrap_or_else(|| process_fault(site)) {
        panic!("test fault at {site}");
    }
}

fn process_fault(site: &str) -> bool {
    static FAULT: OnceLock<Option<(String, AtomicUsize)>> = OnceLock::new();
    let fault = FAULT.get_or_init(|| {
        let raw = std::env::var("GARCON_RS_TEST_PANIC_SITE").ok()?;
        let (site, count) = match raw.rsplit_once(':') {
            Some((site, count)) => (site, count.parse().ok()?),
            None => (raw.as_str(), 1),
        };
        Some((site.to_owned(), AtomicUsize::new(count)))
    });
    fault.as_ref().is_some_and(|(target, remaining)| {
        target == site
            && remaining
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                .is_ok()
    })
}

static GATES: Mutex<Vec<ArmedGate>> = Mutex::new(Vec::new());
static ARMED_GATES: AtomicUsize = AtomicUsize::new(0);
static NEXT_GATE: AtomicU64 = AtomicU64::new(0);

struct ArmedGate {
    id: u64,
    site: &'static str,
    scope: OsString,
    kind: Armed,
}

enum Armed {
    Once {
        entered: oneshot::Sender<()>,
        action: GateAction,
    },
    Every {
        settle: Settle,
        hits: Arc<AtomicUsize>,
    },
}

impl ArmedGate {
    fn stops(&self, site: &'static str, scope: &OsStr) -> bool {
        self.site == site && Path::new(scope).starts_with(&self.scope)
    }

    fn overlaps(&self, site: &'static str, scope: &OsStr) -> bool {
        self.stops(site, scope) || (self.site == site && Path::new(&self.scope).starts_with(scope))
    }
}

enum GateAction {
    Hold {
        released: oneshot::Receiver<Settle>,
        resumed: oneshot::Sender<()>,
    },
    Settle(Settle),
}

type ReleaseSlot = Arc<Mutex<Option<oneshot::Sender<Settle>>>>;

#[derive(Clone, Copy)]
enum Settle {
    Proceed,
    Fail,
    Panic,
}

impl Settle {
    fn reached(self, site: &'static str) -> Reached {
        match self {
            Self::Proceed => Reached::Proceed,
            Self::Fail => Reached::Fail,
            Self::Panic => panic!("test fault at {site}"),
        }
    }
}

#[must_use = "dropping the gate disarms it"]
pub struct Gate {
    id: u64,
    entered: Option<oneshot::Receiver<()>>,
    release: ReleaseSlot,
    resumed: Option<oneshot::Receiver<()>>,
}

#[derive(Clone)]
pub struct GateReleaser {
    release: ReleaseSlot,
}

pub fn hold(site: &'static str, scope: &(impl AsRef<OsStr> + ?Sized)) -> Gate {
    let (release, released) = oneshot::channel();
    let (resumed_point, resumed) = oneshot::channel();
    let mut gate = arm(
        site,
        scope.as_ref(),
        GateAction::Hold {
            released,
            resumed: resumed_point,
        },
        Some(release),
    );
    gate.resumed = Some(resumed);
    gate
}

pub fn pass(site: &'static str, scope: &(impl AsRef<OsStr> + ?Sized)) -> Gate {
    arm(
        site,
        scope.as_ref(),
        GateAction::Settle(Settle::Proceed),
        None,
    )
}

pub fn fail(site: &'static str, scope: &(impl AsRef<OsStr> + ?Sized)) -> Gate {
    arm(site, scope.as_ref(), GateAction::Settle(Settle::Fail), None)
}

pub fn panic(site: &'static str, scope: &(impl AsRef<OsStr> + ?Sized)) -> Gate {
    arm(
        site,
        scope.as_ref(),
        GateAction::Settle(Settle::Panic),
        None,
    )
}

fn arm(
    site: &'static str,
    scope: &OsStr,
    action: GateAction,
    release: Option<oneshot::Sender<Settle>>,
) -> Gate {
    let (entered, reached) = oneshot::channel();
    let id = register(site, scope, Armed::Once { entered, action });
    Gate {
        id,
        entered: Some(reached),
        release: Arc::new(Mutex::new(release)),
        resumed: None,
    }
}

fn register(site: &'static str, scope: &OsStr, kind: Armed) -> u64 {
    let id = NEXT_GATE.fetch_add(1, Ordering::Relaxed);
    let mut gates = lock_gates();
    assert!(
        !gates.iter().any(|gate| gate.overlaps(site, scope)),
        "a gate is already armed at {site} for {scope:?} or a path around it"
    );
    gates.push(ArmedGate {
        id,
        site,
        scope: scope.to_owned(),
        kind,
    });
    ARMED_GATES.fetch_add(1, Ordering::Relaxed);
    id
}

fn disarm(id: u64) {
    let mut gates = lock_gates();
    if let Some(index) = gates.iter().position(|gate| gate.id == id) {
        gates.swap_remove(index);
        ARMED_GATES.fetch_sub(1, Ordering::Relaxed);
    }
}

#[must_use = "dropping the tally disarms it"]
pub struct Tally {
    id: u64,
    hits: Arc<AtomicUsize>,
}

pub fn count(site: &'static str, scope: &(impl AsRef<OsStr> + ?Sized)) -> Tally {
    tally(site, scope.as_ref(), Settle::Proceed)
}

pub fn fail_all(site: &'static str, scope: &(impl AsRef<OsStr> + ?Sized)) -> Tally {
    tally(site, scope.as_ref(), Settle::Fail)
}

fn tally(site: &'static str, scope: &OsStr, settle: Settle) -> Tally {
    let hits = Arc::new(AtomicUsize::new(0));
    let id = register(
        site,
        scope,
        Armed::Every {
            settle,
            hits: hits.clone(),
        },
    );
    Tally { id, hits }
}

impl Tally {
    pub fn count(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

impl Drop for Tally {
    fn drop(&mut self) {
        disarm(self.id);
    }
}

impl Gate {
    pub async fn entered(&mut self) {
        if let Some(entered) = self.entered.as_mut() {
            entered
                .await
                .expect("an armed gate is spent only by its point");
            self.entered = None;
        }
    }

    pub fn entered_blocking(&mut self) {
        if let Some(entered) = self.entered.take() {
            entered
                .blocking_recv()
                .expect("an armed gate is spent only by its point");
        }
    }

    pub fn has_entered(&mut self) -> bool {
        let Some(entered) = self.entered.as_mut() else {
            return true;
        };
        match entered.try_recv() {
            Ok(()) => {
                self.entered = None;
                true
            }
            Err(oneshot::error::TryRecvError::Empty) => false,
            Err(oneshot::error::TryRecvError::Closed) => {
                panic!("an armed gate is spent only by its point")
            }
        }
    }

    pub fn releaser(&self) -> GateReleaser {
        GateReleaser {
            release: self.release.clone(),
        }
    }

    pub fn release(self) {
        self.settle(Settle::Proceed);
    }

    pub async fn release_resumed(mut self) {
        assert!(
            self.has_entered(),
            "a gate awaits its point's resumption only after the point has entered it"
        );
        let resumed = self.resumed.take();
        self.settle(Settle::Proceed);
        if let Some(resumed) = resumed {
            let _ = resumed.await;
        }
    }

    pub fn release_failing(self) {
        self.settle_entered(Settle::Fail);
    }

    pub fn release_panicking(self) {
        self.settle_entered(Settle::Panic);
    }

    fn settle_entered(self, settle: Settle) {
        assert!(
            self.entered.is_none(),
            "a gate fails or panics its point only after the point has entered it"
        );
        self.settle(settle);
    }

    fn settle(self, settle: Settle) {
        send_settle(&self.release, settle);
    }
}

impl GateReleaser {
    pub fn release(&self) {
        send_settle(&self.release, Settle::Proceed);
    }
}

fn send_settle(release: &ReleaseSlot, settle: Settle) {
    let release = release
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(release) = release {
        let _ = release.send(settle);
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        disarm(self.id);
        send_settle(&self.release, Settle::Proceed);
    }
}

fn lock_gates() -> MutexGuard<'static, Vec<ArmedGate>> {
    GATES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn take(site: &'static str, scope: &OsStr) -> Option<GateAction> {
    if ARMED_GATES.load(Ordering::Relaxed) == 0 {
        return None;
    }
    let gate = {
        let mut gates = lock_gates();
        let index = gates.iter().position(|gate| gate.stops(site, scope))?;
        if let Armed::Every { settle, hits } = &gates[index].kind {
            hits.fetch_add(1, Ordering::SeqCst);
            return Some(GateAction::Settle(*settle));
        }
        ARMED_GATES.fetch_sub(1, Ordering::Relaxed);
        gates.swap_remove(index)
    };
    match gate.kind {
        Armed::Once { entered, action } => {
            let _ = entered.send(());
            Some(action)
        }
        Armed::Every { settle, .. } => Some(GateAction::Settle(settle)),
    }
}

fn resumed(settle: Settle, resumed: oneshot::Sender<()>) -> Settle {
    let _ = resumed.send(());
    settle
}

pub fn reach_blocking(site: &'static str, scope: &(impl AsRef<OsStr> + ?Sized)) -> Reached {
    let settle = match take(site, scope.as_ref()) {
        None => Settle::Proceed,
        Some(GateAction::Settle(settle)) => settle,
        Some(GateAction::Hold {
            released,
            resumed: point,
        }) => resumed(
            futures::executor::block_on(released).unwrap_or(Settle::Proceed),
            point,
        ),
    };
    settle.reached(site)
}

pub async fn reach(site: &'static str, scope: &(impl AsRef<OsStr> + ?Sized)) -> Reached {
    let settle = match take(site, scope.as_ref()) {
        None => Settle::Proceed,
        Some(GateAction::Settle(settle)) => settle,
        Some(GateAction::Hold {
            released,
            resumed: point,
        }) => resumed(released.await.unwrap_or(Settle::Proceed), point),
    };
    settle.reached(site)
}

pub fn reach_blocking_with<S: AsRef<OsStr>>(
    site: &'static str,
    scope: impl FnOnce() -> S,
) -> Reached {
    if ARMED_GATES.load(Ordering::Relaxed) == 0 {
        return Reached::Proceed;
    }
    reach_blocking(site, &scope())
}

pub async fn reach_with<S: AsRef<OsStr>>(site: &'static str, scope: impl FnOnce() -> S) -> Reached {
    if ARMED_GATES.load(Ordering::Relaxed) == 0 {
        return Reached::Proceed;
    }
    reach(site, &scope()).await
}

pub struct Scope(Option<OsString>);

impl Scope {
    pub fn new<S: Into<OsString>>(scope: impl FnOnce() -> Option<S>) -> Self {
        Self(scope().map(Into::into))
    }
}

pub fn reach_blocking_scoped(site: &'static str, scope: &Scope) -> Reached {
    match &scope.0 {
        Some(scope) => reach_blocking(site, scope),
        None => Reached::Proceed,
    }
}

pub async fn reach_scoped(site: &'static str, scope: &Scope) -> Reached {
    match &scope.0 {
        Some(scope) => reach(site, scope).await,
        None => Reached::Proceed,
    }
}

pub async fn reach_cancellable(
    site: &'static str,
    scope: &(impl AsRef<OsStr> + ?Sized),
    cancel: &CancellationToken,
) -> Option<Reached> {
    let settle = match take(site, scope.as_ref()) {
        None => Settle::Proceed,
        Some(GateAction::Settle(settle)) => settle,
        Some(GateAction::Hold {
            released,
            resumed: point,
        }) => tokio::select! {
            biased;
            () = cancel.cancelled() => return None,
            settle = released => resumed(settle.unwrap_or(Settle::Proceed), point),
        },
    };
    Some(settle.reached(site))
}
