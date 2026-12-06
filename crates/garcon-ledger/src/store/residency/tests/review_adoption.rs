use std::cell::{Cell, RefCell};

use futures::future::LocalBoxFuture;
use garcon_interface::producer::AgentEstablishedSession;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    adoption::{
        CarryoverQuarantine, LegacyHistoryIntegration, RegisteredTranscriptChat,
        TranscriptAdoptionIntegrations, TranscriptAdoptionOptions, TranscriptAdoptionRegistry,
        TranscriptAdoptionService, TranscriptFrozenHistory, TranscriptSessionCache,
    },
    view_reader::TranscriptViewAdoption,
};

struct Registry {
    session: RefCell<TranscriptSessionCache>,
    repairs: Cell<usize>,
}

impl TranscriptAdoptionRegistry<()> for Registry {
    fn get_chat(&self, chat_id: &str) -> Option<RegisteredTranscriptChat<()>> {
        (chat_id == "target").then(|| RegisteredTranscriptChat {
            agent_id: "synthetic".into(),
            executor_id: None,
            ownership_epoch: "fixture".into(),
            project_path: String::new(),
            model: String::new(),
            settings_by_agent: Default::default(),
            session: self.session.borrow().clone(),
            carryover: (),
            quarantine: None,
        })
    }

    fn update_session_cache(&self, _: &str, session: TranscriptSessionCache) -> LedgerResult<()> {
        self.session.replace(session);
        self.repairs.set(self.repairs.get() + 1);
        Ok(())
    }
}

struct NoImport;

impl TranscriptAdoptionIntegrations for NoImport {
    fn require(&self, _: &str, _: Option<&str>) -> LedgerResult<LegacyHistoryIntegration> {
        panic!("repair must not resolve import integrations")
    }
}

impl TranscriptFrozenHistory<()> for NoImport {
    fn revision(&self, _: &(), _: Option<&CarryoverQuarantine>) -> String {
        panic!("repair must not inspect import revision")
    }

    fn load_all<'a>(
        &'a self,
        _: &'a (),
        _: CancellationToken,
    ) -> LocalBoxFuture<'a, LedgerResult<Vec<garcon_contract::chat_types::ChatMessage>>> {
        panic!("repair must not load frozen history")
    }
}

#[tokio::test]
async fn adoption_ports_refuse_the_other_store_mode_without_fallback() {
    managed(async |_, managed_store| {
        let key = managed_store.register_chat_key("target").unwrap();
        let pin = managed_store.ensure_open_pinned(&key).await.unwrap();
        let unmanaged_root = tempfile::tempdir().unwrap();
        let unmanaged_store = Rc::new(
            TranscriptLedgerStore::new(unmanaged_root.path().to_str().unwrap(), Default::default())
                .unwrap(),
        );
        let seed = |store: &TranscriptLedgerStore| {
            store
                .initialize_current_view(
                    "target",
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap()
        };
        let managed_view = seed(&managed_store);
        let unmanaged_view = seed(&unmanaged_store);
        let service = |store| {
            TranscriptAdoptionService::new(TranscriptAdoptionOptions {
                store,
                registry: Rc::new(Registry {
                    session: RefCell::new(TranscriptSessionCache::default()),
                    repairs: Cell::new(0),
                }),
                integrations: Rc::new(NoImport),
                frozen_history: Rc::new(NoImport),
                on_adopted: None,
                logger: None,
                clock: None,
            })
        };
        let managed_service = service(managed_store);
        let unmanaged_service = service(unmanaged_store);
        let managed: &dyn TranscriptViewAdoption = &managed_service;
        let unmanaged: &dyn TranscriptViewAdoption = &unmanaged_service;
        assert_eq!(managed.ensure(&key, None).await.unwrap(), managed_view);
        assert_eq!(
            unmanaged.ensure_unmanaged("target", None).await.unwrap(),
            unmanaged_view
        );
        assert_eq!(
            managed
                .ensure_unmanaged("target", None)
                .await
                .expect_err("the unmanaged port must reject the managed store")
                .downcast_ref(),
            Some(&Admission::NotInstalled)
        );
        unmanaged
            .ensure(&key, None)
            .await
            .expect_err("the keyed port must not fall back to unmanaged adoption");
        drop(pin);
    })
    .await;
}

#[tokio::test]
async fn the_adoption_port_repairs_only_with_the_live_pin_and_exact_view() {
    managed(async |_, store| {
        let key = store.register_chat_key("target").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        let view = store
            .initialize_current_view(
                "target",
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[LedgerRowDraft {
                        at: "2026-01-01T00:00:00.000Z".into(),
                        provider_meta: None,
                        data: LedgerRowData::Session {
                            detail: AgentEstablishedSession {
                                agent_session_id: "committed-session".into(),
                                native_session: None,
                                native_seed_receipt: None,
                            },
                        },
                    }],
                },
            )
            .unwrap();
        let original = TranscriptSessionCache {
            agent_session_id: Some("old".into()),
            ..Default::default()
        };
        let registry = Rc::new(Registry {
            session: RefCell::new(original.clone()),
            repairs: Cell::new(0),
        });
        let service = TranscriptAdoptionService::new(TranscriptAdoptionOptions {
            store: store.clone(),
            registry: registry.clone(),
            integrations: Rc::new(NoImport),
            frozen_history: Rc::new(NoImport),
            on_adopted: Some(Rc::new(|_| {
                panic!("repair is not an adoption notification")
            })),
            logger: None,
            clock: None,
        });
        let adoption: &dyn TranscriptViewAdoption = &service;
        let stale_view = transcript_view_id("stale").unwrap();
        let stale = adoption
            .repair_pinned_existing(&key, &pin, &stale_view)
            .unwrap_err();
        assert!(matches!(
            stale.downcast_ref(),
            Some(LedgerError::StaleView { .. })
        ));
        let other = store.register_chat_key("other").unwrap();
        let other = store.ensure_open_pinned(&other).await.unwrap();
        let mismatch = adoption
            .repair_pinned_existing(&key, &other, &view.view_id)
            .unwrap_err();
        assert_eq!(mismatch.downcast_ref(), Some(&Admission::Retired));
        assert_eq!(*registry.session.borrow(), original);
        assert_eq!(registry.repairs.get(), 0);

        adoption
            .repair_pinned_existing(&key, &pin, &view.view_id)
            .unwrap();
        assert_eq!(
            registry.session.borrow().agent_session_id.as_deref(),
            Some("committed-session")
        );
        assert_eq!(registry.repairs.get(), 1);
        adoption
            .repair_pinned_existing(&key, &pin, &view.view_id)
            .unwrap();
        assert_eq!(registry.repairs.get(), 1);

        error(store.read::<()>("target", |_| Err("synthetic read failure".into())));
        let fenced = adoption
            .repair_pinned_existing(&key, &pin, &view.view_id)
            .unwrap_err();
        assert!(matches!(
            fenced.downcast_ref(),
            Some(LedgerError::Fenced { .. })
        ));
        assert_eq!(registry.repairs.get(), 1);
    })
    .await;
}
