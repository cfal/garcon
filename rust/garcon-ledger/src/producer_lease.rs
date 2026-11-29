use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use garcon_base::{listener_set::ListenerSet, subscription::Subscription};
use garcon_interface::{
    producer::{AgentProducerEvent, AgentProducerSink},
    resources::ExecutorResult,
};

use crate::errors::TranscriptSinkClosedError;

type Publish = dyn Fn(&ProducerLease, AgentProducerEvent) -> ExecutorResult<()>;
type OnClose = dyn FnOnce(&ProducerLease) -> ExecutorResult<()>;
pub type ProducerClosedListener = dyn Fn() -> ExecutorResult<()>;

pub struct ProducerLease {
    closed: Cell<bool>,
    publish: Box<Publish>,
    on_close: RefCell<Option<Box<OnClose>>>,
    listeners: ListenerSet<ProducerClosedListener>,
}

impl ProducerLease {
    pub fn new(
        publish: impl Fn(&Self, AgentProducerEvent) -> ExecutorResult<()> + 'static,
        on_close: impl FnOnce(&Self) -> ExecutorResult<()> + 'static,
    ) -> Rc<Self> {
        Rc::new(Self {
            closed: Cell::new(false),
            publish: Box::new(publish),
            on_close: RefCell::new(Some(Box::new(on_close))),
            listeners: ListenerSet::default(),
        })
    }

    pub fn sink(self: &Rc<Self>) -> Rc<dyn AgentProducerSink> {
        self.clone()
    }

    pub fn closed(&self) -> bool {
        self.closed.get()
    }

    pub fn on_closed(&self, listener: Rc<ProducerClosedListener>) -> ExecutorResult<Subscription> {
        if self.closed() {
            listener()?;
            Ok(Subscription::new(|| {}))
        } else {
            Ok(self.listeners.subscribe_unique(listener))
        }
    }

    pub fn close(&self) -> ExecutorResult<()> {
        if self.closed.replace(true) {
            return Ok(());
        }
        let on_close = self.on_close.borrow_mut().take();
        if let Some(on_close) = on_close {
            on_close(self)?;
        }
        for listener in self.listeners.iter_live() {
            listener()?;
        }
        self.listeners.clear();
        Ok(())
    }
}

impl AgentProducerSink for ProducerLease {
    fn publish(&self, event: AgentProducerEvent) -> ExecutorResult<()> {
        if self.closed() {
            return Err(TranscriptSinkClosedError.into());
        }
        (self.publish)(self, event)
    }
}
