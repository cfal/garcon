//! Ports `server/controller/snippets/short-name-coordinator.ts`.

use std::{collections::HashSet, future::Future, rc::Rc};

use garcon_base::{event_loop::spawn_started, keyed_lock::KeyedLock, persistence::Persistence};
use tokio_util::task::TaskTracker;

use crate::preambles::store::PreambleStore;

use super::{Result, store::SnippetStore};

pub struct SnippetShortNameCoordinator {
    snippets: Rc<SnippetStore>,
    preambles: Rc<PreambleStore>,
    lock: KeyedLock,
    persistence: Persistence,
    tasks: TaskTracker,
}

impl SnippetShortNameCoordinator {
    pub fn new(snippets: Rc<SnippetStore>, preambles: Rc<PreambleStore>) -> Self {
        Self {
            snippets,
            preambles,
            lock: KeyedLock::new(),
            persistence: Persistence::default(),
            tasks: TaskTracker::new(),
        }
    }

    pub fn has_conflict(&self, short_name: &str, owner: Option<SnippetShortNameOwner<'_>>) -> bool {
        self.snippets.get_by_short_name(short_name).is_some_and(|entry| {
            !matches!(owner, Some(SnippetShortNameOwner::Snippet(id)) if id == entry.id)
        }) || self.preambles.get_by_snippet_short_name(short_name).is_some_and(|entry| {
            !matches!(owner, Some(SnippetShortNameOwner::Preamble(id)) if id == entry.id)
        })
    }

    pub async fn run_mutation<T: 'static>(
        self: &Rc<Self>,
        work: impl Future<Output = Result<T>> + 'static,
    ) -> Result<T> {
        let coordinator = self.clone();
        self.track_mutation(async move {
            coordinator
                .persistence
                .run_exclusive(&coordinator.lock, "snippet-short-names", || work)
                .await?
        })
        .await
    }

    pub(crate) async fn track_mutation<T: 'static>(
        &self,
        work: impl Future<Output = Result<T>> + 'static,
    ) -> Result<T> {
        spawn_started(self.tasks.track_future(work)).await?
    }

    pub async fn drain(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    pub fn persistence(&self) -> Persistence {
        self.persistence.clone()
    }
}

#[derive(Clone, Copy)]
pub enum SnippetShortNameOwner<'a> {
    Snippet(&'a str),
    Preamble(&'a str),
}

pub(super) fn assert_catalogs_do_not_overlap(
    snippets: &SnippetStore,
    preambles: &PreambleStore,
) -> Result<()> {
    let names: HashSet<_> = snippets
        .snapshot()
        .snippets
        .into_iter()
        .map(|entry| entry.definition.short_name)
        .collect();
    let conflict = preambles
        .snapshot()
        .preambles
        .into_iter()
        .filter_map(|entry| entry.definition.snippet_short_name)
        .find(|name| names.contains(name));
    if let Some(name) = conflict {
        return Err(
            format!("Snippet and preamble catalogs contain the same short name: {name}").into(),
        );
    }
    Ok(())
}
