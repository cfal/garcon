use std::{cell::RefCell, rc::Rc};

use indexmap::IndexMap;

pub fn remove_current<S>(sessions: &RefCell<IndexMap<String, Rc<S>>>, id: &str, session: &Rc<S>) {
    let mut sessions = sessions.borrow_mut();
    if sessions
        .get(id)
        .is_some_and(|current| Rc::ptr_eq(current, session))
    {
        sessions.shift_remove(id);
    }
}

pub fn take_session_sources<T>(
    sources: &RefCell<Vec<Rc<T>>>,
    active: &RefCell<Option<Rc<T>>>,
) -> Vec<Rc<T>> {
    let mut sources = sources.take();
    if let Some(active) = &*active.borrow()
        && !sources.iter().any(|source| Rc::ptr_eq(source, active))
    {
        sources.push(active.clone());
    }
    sources
}

pub fn session_for_chat<S>(
    sessions: &RefCell<IndexMap<String, Rc<S>>>,
    id: Option<&str>,
    chat_id: &str,
    owner: impl FnOnce(&S) -> &str,
) -> Option<Rc<S>> {
    let session = id.and_then(|id| sessions.borrow().get(id).cloned());
    session.filter(|session| owner(session) == chat_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_an_absent_id_and_releases_the_lookup_borrow_before_checking_ownership() {
        let session = Rc::new("owner".to_owned());
        let sessions = RefCell::new(IndexMap::from([("id".to_owned(), session.clone())]));
        let held = sessions.borrow_mut();
        assert!(session_for_chat(&sessions, None, "owner", String::as_str).is_none());
        drop(held);

        let selected = session_for_chat(&sessions, Some("id"), "owner", |owner| {
            assert!(sessions.try_borrow_mut().is_ok());
            owner.as_str()
        });
        assert!(selected.is_some_and(|selected| Rc::ptr_eq(&selected, &session)));
    }

    #[test]
    fn drains_sources_in_order_and_only_appends_an_unlisted_active_turn() {
        let older = Rc::new(());
        let newer = Rc::new(());
        let active = Rc::new(());
        for (current, expected) in [
            (newer.clone(), vec![&older, &newer]),
            (active.clone(), vec![&older, &newer, &active]),
        ] {
            let tracked = RefCell::new(vec![older.clone(), newer.clone()]);
            let sources = take_session_sources(&tracked, &RefCell::new(Some(current)));
            assert!(tracked.borrow().is_empty());
            assert_eq!(sources.len(), expected.len());
            assert!(
                sources
                    .iter()
                    .zip(expected)
                    .all(|(source, expected)| Rc::ptr_eq(source, expected))
            );
        }
    }
}
