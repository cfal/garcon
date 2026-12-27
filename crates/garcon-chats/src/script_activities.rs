use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

use garcon_contract::{
    chat_id::ChatId,
    script_permissions::{ScriptActivity, ScriptActivityPhase},
};

const MAX_ACTIVITIES_PER_CHAT: usize = 16;
const MAX_ACTIVITIES: usize = 256;

pub struct ScriptActivityUpdate<'a> {
    pub chat_id: &'a str,
    pub request_view_id: &'a str,
    pub request_ordinal: u64,
    pub tool_id: &'a str,
    pub phase: ScriptActivityPhase,
    pub ownership_epoch: &'a str,
    pub run_id: &'a str,
}

#[derive(Debug, Clone)]
struct ActivityEntry {
    activity: ScriptActivity,
    ownership_epoch: String,
    run_id: String,
}

pub struct ScriptActivityStore {
    entries: RefCell<HashMap<ChatId, BTreeMap<String, ActivityEntry>>>,
    count: Cell<usize>,
    notify: Rc<dyn Fn(&ChatId)>,
}

impl ScriptActivityStore {
    pub fn new(notify: Rc<dyn Fn(&ChatId)>) -> Rc<Self> {
        Rc::new(Self {
            entries: RefCell::default(),
            count: Cell::default(),
            notify,
        })
    }

    pub fn no_notify() -> Rc<Self> {
        Self::new(Rc::new(|_| {}))
    }

    pub fn record(&self, update: ScriptActivityUpdate<'_>) -> bool {
        let Ok(chat) = ChatId::parse_str(update.chat_id) else {
            return false;
        };
        if update.tool_id.is_empty() || update.request_view_id.is_empty() {
            return false;
        }
        let mut entries = self.entries.borrow_mut();
        if let Some(chat_entries) = entries.get_mut(&chat) {
            if let Some(entry) = chat_entries.get_mut(update.tool_id) {
                let changed = entry.activity.phase != update.phase
                    || entry.activity.request_view_id != update.request_view_id
                    || entry.activity.request_ordinal != update.request_ordinal
                    || entry.ownership_epoch != update.ownership_epoch
                    || entry.run_id != update.run_id;
                if changed {
                    entry.activity = ScriptActivity {
                        request_view_id: update.request_view_id.to_owned(),
                        request_ordinal: update.request_ordinal,
                        tool_id: update.tool_id.to_owned(),
                        phase: update.phase,
                    };
                    entry.ownership_epoch = update.ownership_epoch.to_owned();
                    entry.run_id = update.run_id.to_owned();
                    drop(entries);
                    (self.notify)(&chat);
                }
                return true;
            }
            if chat_entries.len() >= MAX_ACTIVITIES_PER_CHAT {
                return false;
            }
        }
        if self.count.get() >= MAX_ACTIVITIES {
            return false;
        }
        entries.entry(chat.clone()).or_default().insert(
            update.tool_id.to_owned(),
            ActivityEntry {
                activity: ScriptActivity {
                    request_view_id: update.request_view_id.to_owned(),
                    request_ordinal: update.request_ordinal,
                    tool_id: update.tool_id.to_owned(),
                    phase: update.phase,
                },
                ownership_epoch: update.ownership_epoch.to_owned(),
                run_id: update.run_id.to_owned(),
            },
        );
        self.count.set(self.count.get() + 1);
        drop(entries);
        (self.notify)(&chat);
        true
    }

    pub fn set_phase(&self, chat_id: &str, tool_id: &str, phase: ScriptActivityPhase) -> bool {
        let Ok(chat) = ChatId::parse_str(chat_id) else {
            return false;
        };
        let mut entries = self.entries.borrow_mut();
        let Some(entry) = entries
            .get_mut(&chat)
            .and_then(|chat_entries| chat_entries.get_mut(tool_id))
        else {
            return false;
        };
        if entry.activity.phase == phase {
            return false;
        }
        entry.activity.phase = phase;
        drop(entries);
        (self.notify)(&chat);
        true
    }

    pub fn resolve_waiting(&self, chat_id: &str, tool_id: &str) -> bool {
        let Ok(chat) = ChatId::parse_str(chat_id) else {
            return false;
        };
        let mut entries = self.entries.borrow_mut();
        let Some(entry) = entries
            .get_mut(&chat)
            .and_then(|chat_entries| chat_entries.get_mut(tool_id))
        else {
            return false;
        };
        if entry.activity.phase != ScriptActivityPhase::Waiting {
            return false;
        }
        entry.activity.phase = ScriptActivityPhase::Running;
        drop(entries);
        (self.notify)(&chat);
        true
    }

    pub fn remove(&self, chat_id: &str, tool_id: &str) -> bool {
        let Ok(chat) = ChatId::parse_str(chat_id) else {
            return false;
        };
        let removed = {
            let mut entries = self.entries.borrow_mut();
            let Some(chat_entries) = entries.get_mut(&chat) else {
                return false;
            };
            let removed = chat_entries.remove(tool_id).is_some();
            if chat_entries.is_empty() {
                entries.remove(&chat);
            }
            removed
        };
        if removed {
            self.count.set(self.count.get().saturating_sub(1));
            (self.notify)(&chat);
        }
        removed
    }

    pub fn clear_chat(&self, chat_id: &str) -> bool {
        let Ok(chat) = ChatId::parse_str(chat_id) else {
            return false;
        };
        let removed = {
            let mut entries = self.entries.borrow_mut();
            entries
                .remove(&chat)
                .map_or(0, |chat_entries| chat_entries.len())
        };
        if removed > 0 {
            self.count.set(self.count.get().saturating_sub(removed));
            (self.notify)(&chat);
        }
        removed > 0
    }

    pub fn clear_all(&self) {
        let chats: Vec<_> = self
            .entries
            .borrow_mut()
            .drain()
            .map(|(chat, _)| chat)
            .collect();
        self.count.set(0);
        for chat in chats {
            (self.notify)(&chat);
        }
    }

    pub fn snapshot(
        &self,
        chat_id: &str,
        transcript_view_id: &str,
        ownership_epoch: &str,
    ) -> Vec<ScriptActivity> {
        let Ok(chat) = ChatId::parse_str(chat_id) else {
            return Vec::new();
        };
        let entries = self.entries.borrow();
        let Some(chat_entries) = entries.get(&chat) else {
            return Vec::new();
        };
        let mut activities: Vec<_> = chat_entries
            .values()
            .filter(|entry| {
                entry.ownership_epoch == ownership_epoch
                    && entry.activity.request_view_id == transcript_view_id
            })
            .map(|entry| entry.activity.clone())
            .collect();
        activities.sort_by(|left, right| {
            left.request_ordinal
                .cmp(&right.request_ordinal)
                .then_with(|| left.tool_id.cmp(&right.tool_id))
        });
        activities
    }

    pub fn len(&self) -> usize {
        self.count.get()
    }

    pub fn is_empty(&self) -> bool {
        self.count.get() == 0
    }

    pub fn has_chat(&self, chat_id: &str) -> bool {
        self.entries.borrow().contains_key(chat_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_chat_tracks_entries_per_chat() {
        let store = ScriptActivityStore::no_notify();
        let first = "1783725900000123";
        let second = "1783725900000456";
        assert!(!store.has_chat(first));
        assert!(!store.has_chat("invalid"));
        let record = |chat_id: &str, tool_id: &str| {
            assert!(store.record(ScriptActivityUpdate {
                chat_id,
                request_view_id: "view",
                request_ordinal: 1,
                tool_id,
                phase: ScriptActivityPhase::Queued,
                ownership_epoch: "epoch",
                run_id: "run",
            }));
        };
        record(first, "tool-a");
        record(first, "tool-b");
        record(second, "tool-c");
        assert!(store.has_chat(first));
        assert!(store.has_chat(second));
        assert!(store.remove(first, "tool-a"));
        assert!(store.has_chat(first));
        assert!(store.remove(first, "tool-b"));
        assert!(!store.has_chat(first));
        assert!(store.has_chat(second));
        assert!(store.clear_chat(second));
        assert!(!store.has_chat(second));
    }
}
