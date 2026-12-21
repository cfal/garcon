use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

use super::{Class, WorkflowJournal};

mod cancellation;
mod sidebar_cache;
mod subscription;
mod support;

impl WorkflowJournal {
    async fn trace_statements(&self, observe: impl Fn(&str) + Send + Sync + 'static) {
        self.call(Class::Normal, Vec::new(), move |store, _| {
            store.trace_statements(observe);
            (Ok(()), None)
        })
        .await
        .unwrap();
    }

    pub(in crate::workflows) async fn trace_sidebar_scans(&self) -> Arc<AtomicUsize> {
        let count = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&count);
        self.trace_statements(move |sql| {
            if sql.contains("SELECT links_json,unresolved FROM workflow_runs") {
                observed.fetch_add(1, Ordering::Relaxed);
            }
        })
        .await;
        count
    }

    pub(in crate::workflows) async fn trace_write_starts<const N: usize>(
        &self,
    ) -> Arc<[OnceLock<Instant>; N]> {
        let starts = Arc::new(std::array::from_fn(|_| OnceLock::new()));
        let observed = Arc::clone(&starts);
        let next = AtomicUsize::new(0);
        self.trace_statements(move |sql| {
            if sql.starts_with("BEGIN IMMEDIATE") {
                let started = Instant::now();
                let index = next.fetch_add(1, Ordering::Relaxed);
                if let Some(slot) = observed.get(index) {
                    slot.set(started).unwrap();
                }
            }
        })
        .await;
        starts
    }
}
