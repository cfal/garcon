use std::collections::HashMap;

use garcon_contract::pull_request_reviews::PullRequestReviewRunState as RunState;

const MAX_UNRESOLVED: usize = 256;

pub(super) enum Delta<'a> {
    Requested { id: &'a str, deadline: i64 },
    Ended(&'a str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Update {
    State {
        desired: RunState,
        earliest_deadline: Option<i64>,
    },
    Overflow,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Observed {
    pub head: Option<Update>,
    pub overflowed: bool,
}

#[derive(Default)]
pub(super) struct PermissionUpdates {
    unresolved: HashMap<String, i64>,
    next: Option<Update>,
    driving: bool,
    overflowed: bool,
}

impl PermissionUpdates {
    pub(super) fn discard_head(&mut self) {
        self.driving = false;
        self.next = None;
    }

    pub(super) fn observe(&mut self, delta: Delta<'_>) -> Observed {
        if self.overflowed {
            return Observed::default();
        }
        match delta {
            Delta::Requested { id, deadline } => {
                if !self.unresolved.contains_key(id) {
                    if self.unresolved.len() == MAX_UNRESOLVED {
                        self.unresolved = HashMap::new();
                        self.overflowed = true;
                        return Observed {
                            head: self.enqueue(Update::Overflow),
                            overflowed: true,
                        };
                    }
                    self.unresolved.insert(id.into(), deadline);
                }
            }
            Delta::Ended(id) => {
                self.unresolved.remove(id);
            }
        }

        let earliest_deadline = self.unresolved.values().min().copied();
        let desired = if earliest_deadline.is_some() {
            RunState::NeedsInput
        } else {
            RunState::Reviewing
        };
        Observed {
            head: self.enqueue(Update::State {
                desired,
                earliest_deadline,
            }),
            overflowed: false,
        }
    }

    fn enqueue(&mut self, update: Update) -> Option<Update> {
        if self.driving {
            self.next = Some(update);
            None
        } else {
            self.driving = true;
            Some(update)
        }
    }

    // The next slot owns the latest deadline even if it leaves the DB state unchanged.
    pub(super) fn settle_head(&mut self) -> Option<Update> {
        let next = self.next.take();
        self.driving = next.is_some();
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn requested(id: &str, deadline: i64) -> Delta<'_> {
        Delta::Requested { id, deadline }
    }

    fn state(earliest_deadline: Option<i64>) -> Update {
        Update::State {
            desired: if earliest_deadline.is_some() {
                RunState::NeedsInput
            } else {
                RunState::Reviewing
            },
            earliest_deadline,
        }
    }

    #[test]
    fn held_head_only_retains_the_latest_state_and_deadline() {
        let mut updates = PermissionUpdates::default();
        assert_eq!(
            updates.observe(requested("first", 10)).head,
            Some(state(Some(10)))
        );
        for _ in 0..1_000 {
            assert_eq!(updates.observe(Delta::Ended("first")), Observed::default());
            assert_eq!(updates.observe(requested("first", 30)), Observed::default());
        }
        assert_eq!(updates.settle_head(), Some(state(Some(30))));
        assert_eq!(updates.observe(Delta::Ended("first")), Observed::default());
        assert_eq!(updates.settle_head(), Some(state(None)));
        assert_eq!(updates.settle_head(), None);
        assert_eq!(
            updates.observe(requested("fresh", 80)).head,
            Some(state(Some(80)))
        );
    }

    #[test]
    fn seventeenth_request_before_first_resolution_remains_live() {
        let mut updates = PermissionUpdates::default();
        assert_eq!(
            updates.observe(requested("1", 10)).head,
            Some(state(Some(10)))
        );
        for id in 2..=17 {
            assert_eq!(
                updates.observe(requested(&id.to_string(), id * 10)),
                Observed::default()
            );
        }
        assert_eq!(updates.unresolved.len(), 17);
        assert_eq!(updates.observe(Delta::Ended("1")), Observed::default());
        assert_eq!(updates.settle_head(), Some(state(Some(20))));
        assert_eq!(updates.unresolved.len(), 16);
    }

    #[test]
    fn distinct_request_past_the_cap_enqueues_one_overflow_behind_the_held_head() {
        let mut updates = PermissionUpdates::default();
        for id in 0..MAX_UNRESOLVED {
            assert!(!updates.observe(requested(&id.to_string(), 10)).overflowed);
        }
        assert_eq!(updates.unresolved.len(), MAX_UNRESOLVED);
        assert_eq!(updates.observe(requested("0", 20)), Observed::default());
        assert_eq!(
            updates.observe(requested("overflow", 20)),
            Observed {
                head: None,
                overflowed: true
            }
        );
        assert!(updates.unresolved.is_empty());
        assert_eq!(updates.observe(Delta::Ended("0")), Observed::default());
        assert_eq!(updates.observe(requested("late", 30)), Observed::default());
        assert_eq!(updates.settle_head(), Some(Update::Overflow));
        assert_eq!(updates.settle_head(), None);
    }
}
