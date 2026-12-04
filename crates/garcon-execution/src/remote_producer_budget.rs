use std::{cell::RefCell, collections::HashMap, hash::Hash, rc::Rc};

pub(crate) use garcon_interface::producer::REMOTE_PRODUCER_FRAME_OVERHEAD_BYTES as FRAME_OVERHEAD;

use garcon_link::{
    limits::PRODUCER_RELAY_RETENTION_TARGET_BYTES, session_socket::SESSION_MESSAGE_BYTES,
};

// A single chat can consume a worker's entire soft retention target; the
// workspace gives two workers that much credit. Non-droppable facts, the
// pinned replay tail and newest frame can exceed the relay target. Extra
// bytes already evicted at the worker and more than two simultaneous full
// replays can exhaust credit, refusing only the binding that cannot fit.
const CHAT_BYTES: usize = PRODUCER_RELAY_RETENTION_TARGET_BYTES;
const WORKSPACE_BYTES: usize = 2 * PRODUCER_RELAY_RETENTION_TARGET_BYTES;

// Includes two queue slots (capacity slack) and 192 bytes for the frontier
// entry, receipt callback, copied IDs and allocation bookkeeping.
const _: () = assert!(CHAT_BYTES >= SESSION_MESSAGE_BYTES + FRAME_OVERHEAD);

pub struct RemoteProducerBudget<K> {
    usage: RefCell<Usage<K>>,
}

struct Usage<K> {
    workspace: usize,
    chats: HashMap<K, usize>,
}

impl<K> Default for RemoteProducerBudget<K> {
    fn default() -> Self {
        Self {
            usage: RefCell::new(Usage {
                workspace: 0,
                chats: HashMap::new(),
            }),
        }
    }
}

impl<K: Copy + Eq + Hash> RemoteProducerBudget<K> {
    #[cfg(feature = "test-support")]
    pub fn workspace_bytes_for_test(&self) -> usize {
        self.usage.borrow().workspace
    }

    pub fn reserve(self: &Rc<Self>, chat: K, wire_bytes: usize) -> Option<Credit<K>> {
        let bytes = wire_bytes.checked_add(FRAME_OVERHEAD)?;
        let mut usage = self.usage.borrow_mut();
        if bytes > WORKSPACE_BYTES - usage.workspace
            || bytes > CHAT_BYTES - usage.chats.get(&chat).copied().unwrap_or(0)
        {
            return None;
        }
        usage.workspace += bytes;
        *usage.chats.entry(chat).or_default() += bytes;
        Some(Credit {
            budget: self.clone(),
            chat,
            bytes,
        })
    }
}

pub struct Credit<K: Eq + Hash> {
    budget: Rc<RemoteProducerBudget<K>>,
    chat: K,
    bytes: usize,
}

impl<K: Eq + Hash> Drop for Credit<K> {
    fn drop(&mut self) {
        let mut usage = self.budget.usage.borrow_mut();
        usage.workspace -= self.bytes;
        if let Some(charge) = usage.chats.get_mut(&self.chat) {
            *charge -= self.bytes;
            if *charge == 0 {
                usage.chats.remove(&self.chat);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_maximum_wire_packet_fits_and_aggregate_pressure_rejects_only_new_credit() {
        let budget = Rc::new(RemoteProducerBudget::default());
        drop(budget.reserve("a", SESSION_MESSAGE_BYTES).unwrap());
        let fits_twice = SESSION_MESSAGE_BYTES - FRAME_OVERHEAD;
        let mut held: Vec<_> = ["a", "a", "b", "b"]
            .into_iter()
            .map(|chat| budget.reserve(chat, fits_twice).unwrap())
            .collect();
        assert!(budget.reserve("a", 1).is_none());
        assert!(budget.reserve("c", 1).is_none());
        held.pop();
        assert!(budget.reserve("c", fits_twice).is_some());
        drop(held);
        assert!(budget.usage.borrow().chats.is_empty());
        assert_eq!(budget.usage.borrow().workspace, 0);
    }

    #[test]
    fn even_the_shortest_producer_envelope_pays_a_full_entry_charge() {
        // A single digit and one-byte resource IDs give the most optimistic
        // count; real binding IDs and rising sequence numbers can only lower it.
        let wire = r#"{"type":"producer","seq":1,"notification":{"binding":{"executorId":"e","instanceId":"w","integrationId":"a","kind":"producer","id":"b"},"event":{"type":"publication-gap"}}}"#;
        let expected = CHAT_BYTES / (wire.len() + FRAME_OVERHEAD);
        let budget = Rc::new(RemoteProducerBudget::default());
        let held: Vec<_> = std::iter::from_fn(|| budget.reserve("a", wire.len())).collect();
        assert_eq!(held.len(), expected);
        assert_eq!(
            budget.usage.borrow().workspace,
            expected * (wire.len() + FRAME_OVERHEAD)
        );
        assert!(budget.reserve("b", wire.len()).is_some());
        println!(
            "remote producer credit: {expected} minimal entries at {} bytes each",
            wire.len() + FRAME_OVERHEAD
        );
        drop(held);
        assert_eq!(budget.usage.borrow().workspace, 0);
    }
}
