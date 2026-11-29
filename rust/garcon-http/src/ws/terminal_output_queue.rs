//! Rotates pending terminal output by attachment while respecting both limits.

use std::collections::VecDeque;

use bytes::Bytes;
use garcon_contract::terminal::{TerminalStreamServerMessage, terminal_id_for_message};

const MAX_MESSAGES: usize = 256;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_ATTACHMENT_BYTES: usize = 2 * 1024 * 1024;

#[derive(PartialEq, Eq)]
struct QueueKey {
    terminal_id: Option<String>,
    attachment_id: Option<String>,
}

struct Queue {
    key: QueueKey,
    messages: VecDeque<Bytes>,
    bytes: usize,
}

#[derive(Default)]
pub(super) struct TerminalOutputQueue {
    queues: VecDeque<Queue>,
    messages: usize,
    bytes: usize,
    pub backpressured: bool,
}

impl TerminalOutputQueue {
    pub fn should_enqueue(&self) -> bool {
        self.backpressured || self.messages > 0
    }

    pub fn enqueue(&mut self, message: &TerminalStreamServerMessage, payload: Bytes) -> bool {
        if self.messages >= MAX_MESSAGES || self.bytes + payload.len() > MAX_BYTES {
            return false;
        }
        let terminal_id = terminal_id_for_message(message);
        let attachment_id = terminal_id.as_ref().and(message.attachment_id.clone());
        let key = QueueKey {
            terminal_id,
            attachment_id,
        };
        if let Some(queue) = self.queues.iter_mut().find(|queue| queue.key == key) {
            if queue.bytes + payload.len() > MAX_ATTACHMENT_BYTES {
                return false;
            }
            self.bytes += payload.len();
            queue.bytes += payload.len();
            queue.messages.push_back(payload);
        } else {
            if payload.len() > MAX_ATTACHMENT_BYTES {
                return false;
            }
            self.bytes += payload.len();
            self.queues.push_back(Queue {
                key,
                bytes: payload.len(),
                messages: VecDeque::from([payload]),
            });
        }
        self.messages += 1;
        true
    }

    pub fn next(&mut self) -> Option<Bytes> {
        let mut queue = self.queues.pop_front()?;
        let message = queue.messages.pop_front()?;
        queue.bytes -= message.len();
        self.messages -= 1;
        self.bytes -= message.len();
        if !queue.messages.is_empty() {
            self.queues.push_back(queue);
        }
        Some(message)
    }

    pub fn clear_attachment(&mut self, terminal_id: &str, attachment_id: Option<&str>) {
        if let Some(index) = self.queues.iter().position(|queue| {
            queue.key.terminal_id.as_deref() == Some(terminal_id)
                && queue.key.attachment_id.as_deref() == attachment_id
        }) && let Some(queue) = self.queues.remove(index)
        {
            self.bytes -= queue.bytes;
            self.messages -= queue.messages.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::terminal::TerminalStreamServerPayload;

    fn message(terminal: &str, attachment: &str) -> TerminalStreamServerMessage {
        TerminalStreamServerMessage {
            payload: TerminalStreamServerPayload::TerminalTerminated {
                terminal_id: terminal.into(),
            },
            attachment_id: Some(attachment.into()),
        }
    }

    #[test]
    fn does_not_clear_replacement_attachment_output_during_stale_cleanup() {
        let mut queue = TerminalOutputQueue::default();
        assert!(queue.enqueue(&message("terminal", "new"), Bytes::from_static(b"new")));
        assert!(queue.enqueue(&message("terminal", "old"), Bytes::from_static(b"old")));
        queue.clear_attachment("terminal", Some("old"));
        assert_eq!(queue.next().unwrap(), "new");
        assert_eq!(queue.next(), None);
    }

    fn three_unattached_terminals() -> TerminalOutputQueue {
        let mut queue = TerminalOutputQueue::default();
        for (terminal, payload) in [
            ("a", "a1"),
            ("a", "a2"),
            ("b", "b1"),
            ("b", "b2"),
            ("c", "c1"),
        ] {
            let mut message = message(terminal, "");
            message.attachment_id = None;
            assert!(queue.enqueue(&message, Bytes::from_static(payload.as_bytes())));
        }
        queue
    }

    #[test]
    fn clears_only_one_terminal_and_preserves_fair_delivery_for_the_others() {
        let mut queue = three_unattached_terminals();
        queue.clear_attachment("a", None);
        assert_eq!(queue.next().unwrap(), "b1");
        assert_eq!(queue.next().unwrap(), "c1");
        assert_eq!(queue.next().unwrap(), "b2");
        assert_eq!(queue.next(), None);
    }

    #[test]
    fn keeps_rotation_bookkeeping_valid_when_clearing_before_the_current_index() {
        let mut queue = three_unattached_terminals();
        assert_eq!(queue.next().unwrap(), "a1");
        queue.clear_attachment("a", None);
        assert_eq!(queue.next().unwrap(), "b1");
        assert_eq!(queue.next().unwrap(), "c1");
        assert_eq!(queue.next().unwrap(), "b2");
        assert_eq!(queue.next(), None);
    }

    #[test]
    fn rotates_attachments_and_clears_only_the_retired_generation() {
        let mut queue = TerminalOutputQueue::default();
        for (message, bytes) in [
            (&message("a", "old"), "old"),
            (&message("a", "new"), "a1"),
            (&message("a", "new"), "a2"),
            (&message("b", "current"), "b1"),
        ] {
            assert!(queue.enqueue(message, Bytes::from_static(bytes.as_bytes())));
        }
        queue.clear_attachment("a", Some("old"));
        assert_eq!(queue.next().unwrap(), "a1");
        assert_eq!(queue.next().unwrap(), "b1");
        assert_eq!(queue.next().unwrap(), "a2");
    }

    #[test]
    fn enforces_count_and_attachment_byte_budgets() {
        let mut queue = TerminalOutputQueue::default();
        let a = message("term", "one");
        let b = message("term", "two");
        let limit = Bytes::from(vec![0; MAX_ATTACHMENT_BYTES]);
        assert!(queue.enqueue(&a, limit));
        assert!(!queue.enqueue(&a, Bytes::from_static(b"x")));
        for _ in 1..MAX_MESSAGES {
            assert!(queue.enqueue(&b, Bytes::from_static(b"x")));
        }
        assert!(!queue.enqueue(&b, Bytes::from_static(b"x")));
        queue.clear_attachment("term", Some("one"));
        assert!(queue.enqueue(&b, Bytes::from_static(b"y")));
    }
}
