use std::{
    cell::{Cell, RefCell},
    future::ready,
    rc::Rc,
};

use futures::future::LocalBoxFuture;
use garcon_base::{listener_set::ListenerSet, subscription::Subscription};
use garcon_interface::{
    producer::{AgentProducerEvent, AgentProducerSink},
    resources::ExecutorResult,
};

use crate::{errors::TranscriptSinkClosedError, service::LeaseWriter, store::LedgerPin};

type Publish =
    dyn Fn(&ProducerLease, AgentProducerEvent, &mut dyn FnMut(ProducerWrite)) -> ExecutorResult<()>;
type OnClose = dyn FnOnce(&ProducerLease) -> ExecutorResult<()>;
pub type ProducerClosedListener = dyn Fn() -> ExecutorResult<()>;

pub enum ProducerWrite {
    Registered,
    NoOp,
}

/// Whether an event can be published inline under ADR-035 residency.
pub enum WriterReadiness {
    /// Publication commits inline. The pin, when present, keeps an idle
    /// chat's writer installed until the caller drops it.
    Ready(Option<LedgerPin>),
    /// No run pins the chat and its writer is evicted or checked out, so the
    /// caller warms it with `warm_writer` before publishing.
    Cold,
}

/// The capability a transcript producer publishes through. Core closes it
/// explicitly, after the run's terminal publication, as the original does.
///
/// It has no `Drop`. The ledger service holds every open lease until `close`
/// removes it, so an open lease is dropped only with the service itself, when
/// `on_close` has nothing left to release. Its close listeners spawn binding
/// cleanup, which must not run from drop glue while the service unwinds.
pub struct ProducerLease {
    closed: Cell<bool>,
    publish: Box<Publish>,
    on_close: RefCell<Option<Box<OnClose>>>,
    listeners: ListenerSet<ProducerClosedListener>,
    close_subscriptions: RefCell<Vec<Subscription>>,
    writer: Option<LeaseWriter>,
}

impl ProducerLease {
    pub fn new(
        publish: impl Fn(&Self, AgentProducerEvent) -> ExecutorResult<()> + 'static,
        on_close: impl FnOnce(&Self) -> ExecutorResult<()> + 'static,
    ) -> Rc<Self> {
        Self::with_disposition(
            move |lease, event, settled| {
                publish(lease, event)?;
                settled(ProducerWrite::Registered);
                Ok(())
            },
            on_close,
            None,
        )
    }

    pub(crate) fn with_disposition(
        publish: impl Fn(&Self, AgentProducerEvent, &mut dyn FnMut(ProducerWrite)) -> ExecutorResult<()>
        + 'static,
        on_close: impl FnOnce(&Self) -> ExecutorResult<()> + 'static,
        writer: Option<LeaseWriter>,
    ) -> Rc<Self> {
        Rc::new(Self {
            closed: Cell::new(false),
            publish: Box::new(publish),
            on_close: RefCell::new(Some(Box::new(on_close))),
            listeners: ListenerSet::default(),
            close_subscriptions: RefCell::default(),
            writer,
        })
    }

    pub fn sink(self: &Rc<Self>) -> Rc<dyn AgentProducerSink> {
        self.clone()
    }

    pub fn closed(&self) -> bool {
        self.closed.get()
    }

    /// Pins an idle chat's installed writer for one inline event, or reports
    /// that it must be warmed first. A closed lease is ready to reject inline.
    pub fn ready_writer(&self) -> WriterReadiness {
        match &self.writer {
            Some(writer) if !self.closed() => writer.readiness(),
            _ => WriterReadiness::Ready(None),
        }
    }

    /// Installs the chat's writer off the loop and pins it, waiting out a
    /// maintenance checkout. Resolves to `None` when no ledger writer exists.
    pub fn warm_writer(&self) -> LocalBoxFuture<'static, ExecutorResult<Option<LedgerPin>>> {
        match &self.writer {
            Some(writer) if !self.closed() => writer.warm(),
            _ => Box::pin(ready(Ok(None))),
        }
    }

    /// Reports the registered commit or proved no-op separately from errors
    /// in subsequent synchronous command dispatch.
    pub fn publish_with_disposition(
        &self,
        event: AgentProducerEvent,
        settled: &mut dyn FnMut(ProducerWrite),
    ) -> ExecutorResult<()> {
        if self.closed() {
            return Err(TranscriptSinkClosedError.into());
        }
        (self.publish)(self, event, settled)
    }

    pub fn on_closed(&self, listener: Rc<ProducerClosedListener>) -> ExecutorResult<Subscription> {
        if self.closed() {
            listener()?;
            Ok(Subscription::new(|| {}))
        } else {
            Ok(self.listeners.subscribe_unique(listener))
        }
    }

    /// Keeps binding cleanup attached even if its registration fails before close.
    pub fn retain_close_subscription(&self, subscription: Subscription) {
        if !self.closed() {
            self.close_subscriptions.borrow_mut().push(subscription);
        }
    }

    pub fn close(&self) -> ExecutorResult<()> {
        if self.closed.replace(true) {
            return Ok(());
        }
        let subscriptions = self.close_subscriptions.take();
        let on_close = self.on_close.borrow_mut().take();
        if let Some(on_close) = on_close {
            on_close(self)?;
        }
        for listener in self.listeners.iter_live() {
            listener()?;
        }
        self.listeners.clear();
        drop(subscriptions);
        Ok(())
    }
}

impl AgentProducerSink for ProducerLease {
    fn publish(&self, event: AgentProducerEvent) -> ExecutorResult<()> {
        self.publish_with_disposition(event, &mut |_| {})
    }
}
