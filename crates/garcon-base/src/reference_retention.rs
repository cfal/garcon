//! Holds durable references across persistence and publication.

use std::{cell::RefCell, collections::HashMap, error::Error, rc::Rc};

/// Protects the proposed and previous IDs, in that order, until publication settles.
pub type RetainReferences =
    Rc<dyn Fn(&[String], &[String]) -> Result<ReferenceLease, Box<dyn Error>>>;

#[must_use = "the lease releases references when dropped"]
pub struct ReferenceLease(Option<Box<dyn FnOnce()>>);

impl ReferenceLease {
    pub fn new(release: impl FnOnce() + 'static) -> Self {
        Self(Some(Box::new(release)))
    }
}

impl Drop for ReferenceLease {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

#[derive(Default)]
pub struct ReferenceWrites(Rc<RefCell<HashMap<String, usize>>>);

impl ReferenceWrites {
    pub fn retain(&self, ids: impl IntoIterator<Item = String>) -> ReferenceLease {
        let ids: Vec<_> = ids.into_iter().collect();
        {
            let mut writers = self.0.borrow_mut();
            for id in &ids {
                *writers.entry(id.clone()).or_default() += 1;
            }
        }
        let owner = self.0.clone();
        ReferenceLease::new(move || {
            let mut writers = owner.borrow_mut();
            for id in ids {
                // INFALLIBLE: each lease owns exactly the counts it added.
                let count = writers.get_mut(&id).expect("retained reference");
                *count -= 1;
                if *count == 0 {
                    writers.remove(&id);
                }
            }
        })
    }

    pub fn contains(&self, id: &str) -> bool {
        self.0.borrow().contains_key(id)
    }
}

#[cfg(test)]
mod tests {
    use super::ReferenceWrites;

    #[test]
    fn overlapping_leases_protect_each_id_until_its_last_publication() {
        let writes = ReferenceWrites::default();
        let first = writes.retain(["old".into(), "shared".into()]);
        let second = writes.retain(["shared".into(), "new".into()]);
        drop(first);
        assert!(!writes.contains("old"));
        assert!(writes.contains("shared"));
        assert!(writes.contains("new"));
        drop(second);
        assert!(!writes.contains("shared"));
        assert!(!writes.contains("new"));
    }
}
