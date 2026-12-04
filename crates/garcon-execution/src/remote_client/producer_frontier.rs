use std::{collections::BTreeMap, ops::RangeInclusive};

use garcon_interface::producer::RemoteProducerDisposition;

#[derive(Default)]
pub(super) struct Frontier {
    received: u64,
    settled: u64,
    admitted: BTreeMap<u64, Admission>,
}

struct Admission {
    first: u64,
    result: Option<(bool, RemoteProducerDisposition)>,
}

impl Frontier {
    pub(super) fn settled(&self) -> u64 {
        self.settled
    }

    /// Records receipt separately from admission, which a refusal may roll back.
    pub(super) fn admit(&mut self, seq: u64) -> Option<Option<RangeInclusive<u64>>> {
        self.received = self.received.max(seq);
        let covered = self
            .admitted
            .last_key_value()
            .map_or(self.settled, |(&seq, _)| seq);
        if seq <= covered {
            return None;
        }
        let first = covered + 1;
        self.admitted.insert(
            seq,
            Admission {
                first,
                result: None,
            },
        );
        Some((first < seq).then(|| first..=seq - 1))
    }

    pub(super) fn refuse(&mut self, seq: u64) {
        self.admitted.remove(&seq);
    }

    pub(super) fn complete(
        &mut self,
        seq: u64,
        gap_registered: bool,
        disposition: RemoteProducerDisposition,
    ) -> bool {
        let Some(admission) = self.admitted.get_mut(&seq) else {
            return false;
        };
        admission.result = Some((gap_registered, disposition));
        let previous = self.settled;
        while let Some((&seq, admission)) = self.admitted.first_key_value() {
            let Some((gap_registered, disposition)) = admission.result else {
                break;
            };
            if admission.first > self.settled + 1 {
                break;
            }
            if admission.first != seq && gap_registered {
                self.settled = seq - 1;
            }
            if self.settled + 1 != seq || disposition == RemoteProducerDisposition::Failed {
                break;
            }
            self.settled = seq;
            self.admitted.pop_first();
        }
        self.settled != previous
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RemoteProducerDisposition::{Failed, Gap, NoOp, Registered};

    #[test]
    fn replay_deduplicates_pending_identities_without_fabricating_a_gap() {
        let mut frontier = Frontier::default();
        assert_eq!(frontier.admit(1), Some(None));
        assert!(frontier.complete(1, false, Registered));
        assert_eq!(frontier.admit(2), Some(None));
        assert_eq!(frontier.admit(2), None);
        assert_eq!(frontier.admit(3), Some(None));
        assert_eq!(frontier.admit(3), None);
        assert_eq!(frontier.received, 3);
        assert_eq!(frontier.settled(), 1);
        assert!(!frontier.complete(3, false, NoOp));
        assert!(frontier.complete(2, false, Registered));
        assert_eq!(frontier.settled(), 3);
        assert_eq!(frontier.admit(2), None);
    }

    #[test]
    fn a_proved_gap_settles_separately_from_a_failed_body() {
        let mut frontier = Frontier::default();
        assert_eq!(frontier.admit(1), Some(None));
        assert_eq!(frontier.admit(4), Some(Some(2..=3)));
        assert_eq!(frontier.admit(5), Some(None));
        assert!(!frontier.complete(4, true, Failed));
        assert!(!frontier.complete(5, false, Gap));
        assert!(frontier.complete(1, false, Registered));
        assert_eq!(frontier.settled(), 3);
        assert_eq!(frontier.received, 5);
    }

    #[test]
    fn neither_an_unregistered_gap_nor_refused_data_can_advance_settlement() {
        let mut frontier = Frontier::default();
        assert_eq!(frontier.admit(2), Some(Some(1..=1)));
        assert!(!frontier.complete(2, false, Registered));
        assert_eq!(frontier.admit(3), Some(None));
        frontier.refuse(3);
        assert!(!frontier.complete(3, true, Registered));
        assert_eq!(frontier.settled(), 0);
        assert_eq!(frontier.received, 3);
    }
}
