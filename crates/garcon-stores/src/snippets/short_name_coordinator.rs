use std::{collections::HashSet, future::Future, rc::Rc};

use crate::persistence::{DetachedWrites, Persistence};
use garcon_base::keyed_lock::KeyedLock;

use crate::preambles::store::PreambleStore;

use super::{Result, store::SnippetStore};

pub struct SnippetShortNameCoordinator {
    snippets: Rc<SnippetStore>,
    preambles: Rc<PreambleStore>,
    lock: KeyedLock,
    persistence: Persistence,
    tasks: DetachedWrites,
}

impl SnippetShortNameCoordinator {
    pub fn new(snippets: Rc<SnippetStore>, preambles: Rc<PreambleStore>) -> Self {
        Self {
            snippets,
            preambles,
            lock: KeyedLock::new(),
            persistence: Persistence::default(),
            tasks: DetachedWrites::new(),
        }
    }

    pub(crate) fn snippet_names(&self) -> HashSet<String> {
        self.snippets.short_names()
    }

    pub(crate) fn conflict_message(
        &self,
        name: &str,
        owner: Option<SnippetShortNameOwner<'_>>,
    ) -> Option<String> {
        if let Some(entry) = self.snippets.get_by_short_name(name)
            && !matches!(owner, Some(SnippetShortNameOwner::Snippet(id)) if id == entry.id)
        {
            return Some(format!("A snippet named {name} already exists"));
        }
        let entry = self.preambles.get_by_snippet_short_name(name)?;
        if matches!(owner, Some(SnippetShortNameOwner::Preamble(id)) if id == entry.id) {
            return None;
        }
        Some(format!(
            "The preamble \"{}\" already uses the alias {name}",
            entry.definition.title
        ))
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
        self.tasks.run(work).await
    }

    pub async fn drain(&self) {
        self.tasks.drain().await;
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
    let names = snippets.short_names();
    let conflict = preambles
        .snapshot()
        .preambles
        .into_iter()
        .filter_map(|entry| entry.definition.snippet_short_name)
        .find(|name| names.contains(name));
    if let Some(name) = conflict {
        return Err(format!("Snippet and preamble catalogs contain the same alias: {name}").into());
    }
    Ok(())
}
