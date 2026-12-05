//! Holds durable references across persistence and publication.

use std::{
    cell::RefCell,
    collections::HashMap,
    error::Error,
    rc::Rc,
    sync::{Arc, Mutex, PoisonError},
};

/// Protects the proposed and previous IDs, in that order, until publication settles.
pub type RetainReferences =
    Rc<dyn Fn(&[String], &[String]) -> Result<ReferenceLease, Box<dyn Error>>>;

#[must_use = "the lease releases references when dropped"]
pub struct Lease<F: FnOnce() + ?Sized>(Option<Box<F>>);

pub type ReferenceLease = Lease<dyn FnOnce()>;
pub type SendReferenceLease = Lease<dyn FnOnce() + Send>;
pub type SendRetainReferences =
    Arc<dyn Fn(&[String], &[String]) -> Result<SendReferenceLease, Box<dyn Error>> + Send + Sync>;

impl Lease<dyn FnOnce()> {
    pub fn new(release: impl FnOnce() + 'static) -> Self {
        Self(Some(Box::new(release)))
    }
}

impl Lease<dyn FnOnce() + Send> {
    pub fn new(release: impl FnOnce() + Send + 'static) -> Self {
        Self(Some(Box::new(release)))
    }
}

impl<F: FnOnce() + ?Sized> Drop for Lease<F> {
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
        retain(&mut self.0.borrow_mut(), &ids);
        let owner = self.0.clone();
        ReferenceLease::new(move || release(&mut owner.borrow_mut(), ids))
    }

    pub fn contains(&self, id: &str) -> bool {
        self.0.borrow().contains_key(id)
    }
}

#[derive(Default)]
pub struct SendReferenceWrites(Arc<Mutex<HashMap<String, usize>>>);

impl SendReferenceWrites {
    pub fn retain(&self, ids: impl IntoIterator<Item = String>) -> SendReferenceLease {
        let ids: Vec<_> = ids.into_iter().collect();
        retain(
            &mut self.0.lock().unwrap_or_else(PoisonError::into_inner),
            &ids,
        );
        let owner = self.0.clone();
        SendReferenceLease::new(move || {
            release(
                &mut owner.lock().unwrap_or_else(PoisonError::into_inner),
                ids,
            );
        })
    }

    pub fn contains(&self, id: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(id)
    }
}

fn retain(writers: &mut HashMap<String, usize>, ids: &[String]) {
    for id in ids {
        *writers.entry(id.clone()).or_default() += 1;
    }
}

fn release(writers: &mut HashMap<String, usize>, ids: Vec<String>) {
    for id in ids {
        // INFALLIBLE: each lease owns exactly the counts it added.
        let count = writers.get_mut(&id).expect("retained reference");
        *count -= 1;
        if *count == 0 {
            writers.remove(&id);
        }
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
