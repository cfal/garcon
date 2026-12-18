use super::*;

impl TransportInner {
    pub(super) fn has_pending(&self, id: &AcpJsonRpcId) -> bool {
        self.state
            .borrow()
            .pending
            .iter()
            .any(|(pending, _)| pending == id)
    }

    pub(super) fn settle_pending(&self, id: &AcpJsonRpcId, reply: Settled) {
        let entry = {
            let mut state = self.state.borrow_mut();
            let index = state.pending.iter().position(|(pending, _)| pending == id);
            index.map(|index| state.pending.remove(index))
        };
        let Some((_, pending)) = entry else {
            return;
        };
        let PendingRequest {
            on_reply,
            settle,
            timer,
            ..
        } = pending;
        if let Some(timer) = timer {
            timer.abort();
        }
        let mut panicked = None;
        let reply = match on_reply {
            None => reply,
            Some(on_reply) => {
                let delivered = contain_sync("acp.transport.on_reply", || match &reply {
                    Ok(result) => on_reply(AcpReply::Result(result)),
                    Err(error) => on_reply(AcpReply::Error(error.as_ref())),
                });
                match delivered {
                    Ok(Ok(())) => reply,
                    Ok(Err(error)) => Err(Rc::from(error)),
                    Err(report) => {
                        panicked = Some(report);
                        Err(shared_error(REPLY_FAILED))
                    }
                }
            }
        };
        let _ = settle.send(reply);
        if let Some(report) = panicked {
            report.log_with(&create_logger("acp:transport"), REPLY_FAILED, &[]);
        }
    }

    pub(super) fn reject_all_pending(&self, error: &Rc<dyn Error>) {
        let ids: Vec<_> = self
            .state
            .borrow()
            .pending
            .iter()
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.settle_pending(&id, Err(Rc::clone(error)));
        }
    }

    pub(super) fn send_timer_finished(&self, id: u64) {
        let mut state = self.state.borrow_mut();
        if let Some(index) = state.send_timers.iter().position(|(timer, _)| *timer == id) {
            let (_, timer) = state.send_timers.remove(index);
            timer.abort();
        }
    }
}

const REPLY_FAILED: &str = "ACP reply handler failed";
