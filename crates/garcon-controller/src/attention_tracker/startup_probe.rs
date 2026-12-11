use std::cell::Cell;

use super::*;

struct StartupHost {
    enabled: bool,
    reads: Rc<Cell<usize>>,
}

impl AttentionHost for StartupHost {
    fn telegram_enabled(&self) -> Fallible<bool> {
        Ok(self.enabled)
    }

    fn recipient_chat_id(&self) -> String {
        "synthetic-recipient".into()
    }

    fn chat(&self, _: &str) -> Option<AttentionChat> {
        Some(AttentionChat {
            agent_id: "test".into(),
            project_path: "/synthetic".into(),
        })
    }

    fn chat_execution_policy(&self, _: &str) -> Fallible<AgentExecutionPolicy> {
        Ok(AgentExecutionPolicy::Conversation)
    }

    fn chat_name(&self, _: &str) -> Option<String> {
        None
    }

    fn first_message(&self, _: &str) -> Option<String> {
        self.reads.set(self.reads.get() + 1);
        None
    }
}

#[derive(Default)]
struct StartupDelivery(Cell<usize>);

impl AttentionTelegram for StartupDelivery {
    fn is_configured(&self) -> bool {
        true
    }

    fn send_html(&self, _: &str, _: &str) -> Pin<Box<dyn Future<Output = bool>>> {
        self.0.set(self.0.get() + 1);
        Box::pin(std::future::ready(true))
    }
}

pub(crate) struct StartupAttentionProbe {
    tracker: Rc<AttentionTracker>,
    reads: Rc<Cell<usize>>,
    telegram: Rc<StartupDelivery>,
}

impl StartupAttentionProbe {
    pub(crate) fn attach(
        enabled: bool,
        agents: &AgentRegistry,
        coordinator: &ChatExecutionCoordinator,
        registry: &Rc<ChatRegistry>,
    ) -> Self {
        let reads = Rc::new(Cell::new(0));
        let telegram = Rc::new(StartupDelivery::default());
        let tracker = Rc::new_cyclic(|owner| {
            let host = Rc::new(StartupHost {
                enabled,
                reads: reads.clone(),
            });
            let mut tracker = AttentionTracker::new(host, telegram.clone());
            *tracker.subscriptions.get_mut() =
                AttentionTracker::subscribe(owner, agents, coordinator, registry).into();
            tracker
        });
        Self {
            tracker,
            reads,
            telegram,
        }
    }

    pub(crate) async fn stop_and_counts(self) -> (usize, usize) {
        self.tracker.stop();
        self.tracker.drain().await;
        self.counts()
    }

    pub(crate) fn counts(&self) -> (usize, usize) {
        (self.reads.get(), self.telegram.0.get())
    }
}
