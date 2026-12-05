use garcon_contract::chat_order_contracts::{
    BoundaryChatOrderPlacement, ChatOrderBoundary, ChatOrderPlacement, ChatRelativePosition,
    PersistedChatOrderGroup, PersistedChatOrderGroup::*, RelativeChatOrderPlacement,
    ReorderChatErrorCode, ReorderChatRequest, ReorderChatResponse,
};

use super::*;
use crate::settings::chat_order_store::FailedChatReorder;

struct Fixture {
    root: tempfile::TempDir,
    store: Rc<LocalSettingsStore>,
    writer: Arc<FaultWriter>,
    events: Rc<RefCell<Vec<SettingsChange>>>,
    _subscription: Subscription,
}

impl Fixture {
    async fn new(pinned: &[&str], normal: &[&str], archived: &[&str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let raw = json!({
            "ui":{},"paths":{},"chatNames":{},
            "pinnedChatIds":pinned,"normalChatIds":normal,"archivedChatIds":archived,
        });
        tokio::fs::write(root.path().join("project-settings.json"), raw.to_string())
            .await
            .unwrap();
        let writer = Arc::new(FaultWriter::default());
        let store = LocalSettingsStore::open_with_writer(
            root.path().to_str().unwrap(),
            Default::default(),
            writer.clone(),
        )
        .await
        .unwrap();
        writer.writes.store(0, Ordering::Relaxed);
        let events = Rc::new(RefCell::new(Vec::new()));
        let subscription = store.on_change({
            let events = events.clone();
            Rc::new(move |event| {
                events.borrow_mut().push(event.clone());
                Ok(())
            })
        });
        Self {
            root,
            store,
            writer,
            events,
            _subscription: subscription,
        }
    }

    fn order(&self, pinned: &[&str], normal: &[&str], archived: &[&str]) {
        let snapshot = self.store.snapshot();
        assert_eq!(snapshot.pinned_chat_ids, pinned);
        assert_eq!(snapshot.normal_chat_ids, normal);
        assert_eq!(snapshot.archived_chat_ids, archived);
    }

    fn publishes(&self, writes: usize, events: &[SettingsChange]) {
        assert_eq!(self.writer.writes.load(Ordering::Relaxed), writes);
        assert_eq!(self.events.borrow().as_slice(), events);
        assert_eq!(
            self.store.snapshot().remote_settings_version,
            events
                .iter()
                .filter(|event| **event == SettingsChange::RemoteSettings)
                .count() as u64
        );
    }

    async fn disk(&self) -> Vec<u8> {
        tokio::fs::read(self.root.path().join("project-settings.json"))
            .await
            .unwrap()
    }
}

fn reordered(chat_id: &str) -> SettingsChange {
    SettingsChange::List {
        reason: "chats-reordered".into(),
        chat_id: chat_id.into(),
    }
}

fn boundary(chat_id: &str, at: ChatOrderBoundary) -> ReorderChatRequest {
    ReorderChatRequest {
        chat_id: chat_id.into(),
        placement: ChatOrderPlacement::Boundary(BoundaryChatOrderPlacement::new(at)),
    }
}

fn relative(chat_id: &str, reference: &str, at: ChatRelativePosition) -> ReorderChatRequest {
    ReorderChatRequest {
        chat_id: chat_id.into(),
        placement: ChatOrderPlacement::Relative(RelativeChatOrderPlacement::new(
            reference.into(),
            at,
        )),
    }
}

fn known(id: &str) -> bool {
    matches!(id, "a" | "b" | "c" | "d" | "orphan")
}

fn group_lists<'a>(group: PersistedChatOrderGroup, ids: &'a [&'a str]) -> [&'a [&'a str]; 3] {
    match group {
        Pinned => [ids, &[], &[]],
        Normal => [&[], ids, &[]],
        Archived => [&[], &[], ids],
    }
}

mod reorder {
    use super::*;

    #[tokio::test]
    async fn moves_to_the_boundary_of_the_order_group_section() {
        LocalSet::new()
            .run_until(async {
                use ChatOrderBoundary::*;
                for group in [Pinned, Normal, Archived] {
                    for (at, expected) in [(Top, ["b", "a", "c"]), (Bottom, ["a", "c", "b"])] {
                        let [p, n, a] = group_lists(group, &["a", "b", "c"]);
                        let f = Fixture::new(p, n, a).await;
                        let outcome = f
                            .store
                            .reorder_chat(boundary("b", at), known)
                            .await
                            .unwrap()
                            .unwrap();
                        assert_eq!(
                            outcome,
                            ReorderChatResponse {
                                success: true,
                                chat_id: "b".into(),
                                order_group: group,
                                changed: true
                            }
                        );
                        let [p, n, a] = group_lists(group, &expected);
                        f.order(p, n, a);
                        let reopened = LocalSettingsStore::open(
                            f.root.path().to_str().unwrap(),
                            Default::default(),
                        )
                        .await
                        .unwrap()
                        .snapshot();
                        assert_eq!(reopened.pinned_chat_ids, p);
                        assert_eq!(reopened.normal_chat_ids, n);
                        assert_eq!(reopened.archived_chat_ids, a);
                        let mut events = Vec::new();
                        if group == Pinned {
                            events.push(SettingsChange::RemoteSettings);
                        }
                        events.push(reordered("b"));
                        f.publishes(1, &events);
                    }
                }
            })
            .await;
    }

    #[tokio::test]
    async fn places_a_order_group_chat_position_its_reference_after_source_removal() {
        LocalSet::new()
            .run_until(async {
                use ChatRelativePosition::*;
                for group in [Pinned, Normal, Archived] {
                    for (position, expected) in [
                        (Before, ["b", "a", "c", "d"]),
                        (After, ["b", "c", "a", "d"]),
                    ] {
                        let [p, n, a] = group_lists(group, &["a", "b", "c", "d"]);
                        let f = Fixture::new(p, n, a).await;
                        let result = f
                            .store
                            .reorder_chat(relative("a", "c", position), known)
                            .await
                            .unwrap()
                            .unwrap();
                        assert!(result.success);
                        let [p, n, a] = group_lists(group, &expected);
                        f.order(p, n, a);
                    }
                }
            })
            .await;
    }

    #[tokio::test]
    async fn treats_an_existing_name_as_side_effect_free() {
        LocalSet::new()
            .run_until(async {
                use ChatOrderBoundary::*;
                use ChatRelativePosition::*;
                for request in [
                    boundary("a", Top),
                    boundary("c", Bottom),
                    relative("b", "c", Before),
                    relative("b", "a", After),
                ] {
                    let f = Fixture::new(&[], &["a", "b", "c"], &[]).await;
                    let before = f.disk().await;
                    let chat_id = request.chat_id.clone();
                    let outcome = f.store.reorder_chat(request, known).await.unwrap().unwrap();
                    assert_eq!(
                        outcome,
                        ReorderChatResponse {
                            success: true,
                            chat_id,
                            order_group: Normal,
                            changed: false
                        }
                    );
                    f.order(&[], &["a", "b", "c"], &[]);
                    f.publishes(0, &[]);
                    assert_eq!(f.disk().await, before);
                }
            })
            .await;
    }

    #[tokio::test]
    async fn reconciles_a_registry_known_orphan_source_into_normal_order() {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::new(&[], &["a", "b"], &[]).await;
                let outcome = f
                    .store
                    .reorder_chat(boundary("orphan", ChatOrderBoundary::Bottom), known)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    outcome,
                    ReorderChatResponse {
                        success: true,
                        chat_id: "orphan".into(),
                        order_group: Normal,
                        changed: true
                    }
                );
                f.order(&[], &["a", "b", "orphan"], &[]);
            })
            .await;
    }

    #[tokio::test]
    async fn reconciles_a_registry_known_orphan_reference_for_a_relative_normal_move() {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::new(&[], &["a", "b"], &[]).await;
                let outcome = f
                    .store
                    .reorder_chat(relative("a", "orphan", ChatRelativePosition::Before), known)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(outcome.success);
                f.order(&[], &["b", "a", "orphan"], &[]);
            })
            .await;
    }

    async fn assert_missing(request: ReorderChatRequest, message: &str) {
        let f = Fixture::new(&[], &["a", "b"], &[]).await;
        let error = f
            .store
            .reorder_chat(request, known)
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(
            error,
            FailedChatReorder {
                error: message.into(),
                error_code: ReorderChatErrorCode::SessionNotFound,
                status: 404
            }
        );
        f.order(&[], &["a", "b"], &[]);
        f.publishes(0, &[]);
    }

    #[tokio::test]
    async fn rejects_an_unknown_source_without_side_effects() {
        LocalSet::new()
            .run_until(assert_missing(
                boundary("missing", ChatOrderBoundary::Top),
                "Chat not found",
            ))
            .await;
    }

    #[tokio::test]
    async fn rejects_an_unknown_reference_without_side_effects() {
        LocalSet::new()
            .run_until(assert_missing(
                relative("a", "missing", ChatRelativePosition::After),
                "Reference chat not found",
            ))
            .await;
    }

    #[tokio::test]
    async fn rejects_cross_group_placement_and_rolls_back_orphan_reconciliation() {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::new(&["a"], &["b"], &[]).await;
                let error = f
                    .store
                    .reorder_chat(relative("a", "orphan", ChatRelativePosition::After), known)
                    .await
                    .unwrap()
                    .unwrap_err();
                assert_eq!(
                    error,
                    FailedChatReorder {
                        error: "Cross-group reorder is not allowed".into(),
                        error_code: ReorderChatErrorCode::OrderCrossGroup,
                        status: 400
                    }
                );
                f.order(&["a"], &["b"], &[]);
                f.publishes(0, &[]);
            })
            .await;
    }

    #[tokio::test]
    async fn self_heals_duplicate_membership_using_pinned_first_precedence() {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::new(&["a", "a", "b"], &["a", "c"], &["a", "d"]).await;
                let outcome = f
                    .store
                    .reorder_chat(boundary("a", ChatOrderBoundary::Bottom), known)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(outcome.order_group, Pinned);
                f.order(&["b", "a"], &["c"], &["d"]);
                f.publishes(1, &[SettingsChange::RemoteSettings, reordered("a")]);
            })
            .await;
    }

    #[tokio::test]
    async fn serializes_queued_boundary_mutations_in_invocation_order() {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::new(&[], &["a", "b", "c"], &[]).await;
                let (first, second) = tokio::join!(biased;
                    f.store.reorder_chat(boundary("c",ChatOrderBoundary::Top),known),
                    f.store.reorder_chat(boundary("a",ChatOrderBoundary::Bottom),known),
                );
                assert!(first.unwrap().unwrap().changed);
                assert!(second.unwrap().unwrap().changed);
                f.order(&[], &["c", "b", "a"], &[]);
                f.publishes(2, &[reordered("c"), reordered("a")]);
            })
            .await;
    }

    #[tokio::test]
    async fn does_not_emit_a_success_invalidation_when_persistence_fails() {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::new(&[], &["a", "b"], &[]).await;
                let before = f.disk().await;
                *f.writer.failure.lock().unwrap() = Some(false);
                let error = f
                    .store
                    .reorder_chat(boundary("b", ChatOrderBoundary::Top), known)
                    .await
                    .unwrap_err();
                assert_eq!(error.to_string(), "synthetic write failure");
                assert_eq!(f.disk().await, before);
                f.order(&[], &["a", "b"], &[]);
                f.publishes(1, &[]);
            })
            .await;
    }
}

mod sort {
    use super::*;

    fn newest_first(left: &str, right: &str) -> f64 {
        f64::from(u8::from(right.ends_with("-new"))) - f64::from(u8::from(left.ends_with("-new")))
    }

    #[tokio::test]
    async fn sorts_all_persisted_groups_independently_in_one_mutation() {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::new(
                    &["p-old", "p-new"],
                    &["n-old", "n-new"],
                    &["a-old", "a-new"],
                )
                .await;
                assert!(f.store.sort_chat_order(&newest_first, None).await.unwrap());
                f.order(
                    &["p-new", "p-old"],
                    &["n-new", "n-old"],
                    &["a-new", "a-old"],
                );
                f.publishes(1, &[SettingsChange::RemoteSettings, reordered("p-new")]);
            })
            .await;
    }

    #[tokio::test]
    async fn applies_a_pinned_comparator_override_without_changing_other_groups() {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::new(
                    &["p-new", "p-old"],
                    &["n-old", "n-new"],
                    &["a-old", "a-new"],
                )
                .await;
                assert!(
                    f.store
                        .sort_chat_order(
                            &newest_first,
                            Some(&|left, right| newest_first(right, left))
                        )
                        .await
                        .unwrap()
                );
                f.order(
                    &["p-old", "p-new"],
                    &["n-new", "n-old"],
                    &["a-new", "a-old"],
                );
                f.publishes(1, &[SettingsChange::RemoteSettings, reordered("p-old")]);
            })
            .await;
    }

    #[tokio::test]
    async fn preserves_membership_and_stable_ties() {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::new(&["p-a", "p-b"], &["n-a", "n-b", "n-c"], &["a-a"]).await;
                let before = f.disk().await;
                assert!(!f.store.sort_chat_order(&|_, _| 0.0, None).await.unwrap());
                f.order(&["p-a", "p-b"], &["n-a", "n-b", "n-c"], &["a-a"]);
                f.publishes(0, &[]);
                assert_eq!(f.disk().await, before);
            })
            .await;
    }

    #[tokio::test]
    async fn does_not_bump_remote_settings_for_normal_and_archived_changes() {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::new(&["p"], &["n-old", "n-new"], &["a-old", "a-new"]).await;
                assert!(f.store.sort_chat_order(&newest_first, None).await.unwrap());
                f.order(&["p"], &["n-new", "n-old"], &["a-new", "a-old"]);
                f.publishes(1, &[reordered("n-new")]);
            })
            .await;
    }

    #[tokio::test]
    async fn ignores_legacy_pinned_duplicates_when_only_another_group_changes() {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::new(&["p", "p"], &["n-old", "n-new"], &[]).await;
                assert!(f.store.sort_chat_order(&newest_first, None).await.unwrap());
                f.order(&["p", "p"], &["n-new", "n-old"], &[]);
                f.publishes(1, &[reordered("n-new")]);
            })
            .await;
    }

    #[tokio::test]
    async fn serializes_sorting_with_other_order_mutations() {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::new(&[], &["a", "b", "c"], &[]).await;
                let descending = |left: &str, right: &str| match right.cmp(left) {
                    std::cmp::Ordering::Less => -1.0,
                    std::cmp::Ordering::Equal => 0.0,
                    std::cmp::Ordering::Greater => 1.0,
                };
                let (sort, move_chat) = tokio::join!(biased;
                    f.store.sort_chat_order(&descending,None),
                    f.store.reorder_chat(boundary("c",ChatOrderBoundary::Bottom),known),
                );
                assert!(sort.unwrap());
                assert!(move_chat.unwrap().unwrap().changed);
                f.order(&[], &["b", "a", "c"], &[]);
                f.publishes(2, &[reordered("c"), reordered("c")]);
            })
            .await;
    }

    #[tokio::test]
    async fn does_not_emit_a_success_invalidation_when_persistence_fails() {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::new(&[], &["n-old", "n-new"], &[]).await;
                let before = f.disk().await;
                *f.writer.failure.lock().unwrap() = Some(false);
                let error = f
                    .store
                    .sort_chat_order(&newest_first, None)
                    .await
                    .unwrap_err();
                assert_eq!(error.to_string(), "synthetic write failure");
                f.order(&[], &["n-old", "n-new"], &[]);
                f.publishes(1, &[]);
                assert_eq!(f.disk().await, before);
            })
            .await;
    }
}
