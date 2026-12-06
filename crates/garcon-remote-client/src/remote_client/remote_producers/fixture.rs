//! Test-support adapter for observing the installed consumer's settlement.

use garcon_base::listener_set::ListenerSet;

use super::*;

impl ConsumerSlot {
    #[cfg(feature = "test-support")]
    pub(super) fn install_fixture(&self, logger: Rc<dyn Logger>) {
        self.installed
            .borrow_mut()
            .get_or_insert_with(|| Rc::new(FixtureConsumer(logger)));
    }

    pub(super) fn subscribe_fixture(
        owner: &RemoteProducers,
        listener: Rc<ProducerListener>,
    ) -> Box<dyn Fn()> {
        owner
            .fixture_observation()
            .listeners
            .subscribe_unique(listener)
            .into_unsubscribe()
    }
}

impl RemoteProducers {
    pub(super) fn fixture_observation(&self) -> &Rc<FixtureObservation> {
        self.consumer.fixture.get_or_init(|| {
            Rc::new(FixtureObservation {
                producers: self.weak.clone(),
                logger: self.logger.clone(),
                listeners: ListenerSet::default(),
                gaps: RefCell::default(),
            })
        })
    }
}

pub(super) struct FixtureObservation {
    producers: Weak<RemoteProducers>,
    logger: Rc<dyn Logger>,
    listeners: ListenerSet<ProducerListener>,
    gaps: RefCell<Vec<Weak<Binding>>>,
}

impl FixtureObservation {
    pub(super) fn select(
        self: &Rc<Self>,
        consumer: Option<Rc<dyn RemoteProducerConsumer>>,
    ) -> Option<Rc<dyn RemoteProducerConsumer>> {
        let inner = consumer?;
        if self.listeners.iter_live().next().is_none() {
            return Some(inner);
        }
        Some(Rc::new(ObservedConsumer {
            inner,
            tap: self.clone(),
        }))
    }

    fn publish(&self, notification: AgentProducerNotification) {
        for listener in self.listeners.iter_live() {
            if let Err(error) = listener(notification.clone()) {
                let reason = failure_reason(Failure::Error(error.as_ref()));
                self.logger.error(&format!(
                    "Executor producer listener failed ({}, binding={}): {reason}",
                    notification.binding.scope.integration_id, notification.binding.id
                ));
            }
        }
    }

    fn event(&self, binding: AgentProducerBinding, event: AgentProducerNotificationEvent) {
        self.publish(AgentProducerNotification { binding, event });
    }

    fn settled(
        &self,
        binding: &Rc<Binding>,
        raw: Option<&str>,
        had_gap: bool,
        settlement: &RemoteProducerSettlement,
    ) {
        use AgentProducerNotificationEvent::Control;
        use RemoteProducerDisposition::{Failed, Gap};
        let has_gap =
            had_gap && settlement.preceding_gap_registered || settlement.disposition == Gap;
        let current = Rc::downgrade(binding);
        if has_gap {
            let first_gap = {
                let mut gaps = self.gaps.borrow_mut();
                gaps.retain(|previous| previous.strong_count() != 0);
                let first_gap = !gaps.iter().any(|previous| previous.ptr_eq(&current));
                if first_gap {
                    gaps.push(current.clone());
                }
                first_gap
            };
            if first_gap {
                self.event(
                    binding.reference.clone(),
                    Control(AgentProducerControlEvent::PublicationGap),
                );
            }
        }
        if !matches!(settlement.disposition, Failed | Gap)
            && let Ok(event) =
                garcon_js::json::from_str_in_transcript_envelope::<Opaque>(raw.unwrap_or("null"))
            && let Ok(event) = decode_event(&event, &binding.reference.scope)
        {
            self.gaps.borrow_mut().retain(|gap| !gap.ptr_eq(&current));
            self.event(binding.reference.clone(), event);
        }
    }
}

struct ObservedConsumer {
    inner: Rc<dyn RemoteProducerConsumer>,
    tap: Rc<FixtureObservation>,
}

impl RemoteProducerConsumer for ObservedConsumer {
    fn try_offer(
        &self,
        frame: RemoteProducerFrame<'_>,
        receipt: RemoteProducerReceipt,
    ) -> Result<(), (RemoteProducerOfferRefusal, RemoteProducerReceipt)> {
        let Some(state) = self
            .tap
            .producers
            .upgrade()
            .and_then(|producers| producers.bindings.borrow().get(&frame.binding.id).cloned())
        else {
            return self.inner.try_offer(frame, receipt);
        };
        let binding = Rc::downgrade(&state);
        let tap = self.tap.clone();
        let raw = frame.raw_event.as_deref().map(str::to_owned);
        let had_gap = frame.missing_before.is_some();
        // The proxy preserves the original lease, including through a compatible reconnect.
        let proxy = RemoteProducerReceipt::new(state.lifetime.clone(), move |settlement| {
            if let Some(binding) = binding.upgrade() {
                // Observe the admitted event before any derived failure or replay notification.
                tap.settled(&binding, raw.as_deref(), had_gap, &settlement);
            }
            receipt.settle(settlement);
        });
        self.inner.try_offer(frame, proxy)
    }

    fn binding_failed(&self, binding: AgentProducerBinding, error: AgentRunFailureDetail) {
        self.inner.binding_failed(binding.clone(), error.clone());
        self.observe_failure(binding, error);
    }

    fn binding_lost(&self, binding: AgentProducerBinding, error: AgentRunFailureDetail) {
        self.inner.binding_lost(binding.clone(), error.clone());
        self.observe_failure(binding, error);
    }

    fn notify(&self, notification: AgentProducerNotification) {
        self.inner.notify(notification.clone());
        self.tap.publish(notification);
    }
}

impl ObservedConsumer {
    fn observe_failure(&self, binding: AgentProducerBinding, error: AgentRunFailureDetail) {
        self.tap.event(
            binding,
            AgentProducerNotificationEvent::Control(AgentProducerControlEvent::PublicationFailed {
                error,
            }),
        );
    }
}

pub(in crate::remote_client) struct FixtureConsumer(pub(in crate::remote_client) Rc<dyn Logger>);

impl RemoteProducerConsumer for FixtureConsumer {
    fn try_offer(
        &self,
        frame: RemoteProducerFrame<'_>,
        receipt: RemoteProducerReceipt,
    ) -> Result<(), (RemoteProducerOfferRefusal, RemoteProducerReceipt)> {
        let event = decode_remote_event(&frame, self.0.as_ref());
        let (disposition, failure) = match &event {
            AgentProducerNotificationEvent::Control(AgentProducerControlEvent::PublicationGap) => {
                (RemoteProducerDisposition::Gap, None)
            }
            AgentProducerNotificationEvent::Control(
                AgentProducerControlEvent::PublicationFailed { error },
            ) => (RemoteProducerDisposition::Failed, Some(error.clone())),
            _ => (RemoteProducerDisposition::NoOp, None),
        };
        receipt.settle(RemoteProducerSettlement {
            disposition,
            preceding_gap_registered: frame.missing_before.is_some(),
            finished_launch: finished_launch(&event),
            failure,
        });
        Ok(())
    }

    fn binding_failed(&self, _: AgentProducerBinding, _: AgentRunFailureDetail) {}

    fn notify(&self, _: AgentProducerNotification) {}
}
