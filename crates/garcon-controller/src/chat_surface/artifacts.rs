use std::{cell::RefCell, path::Path, rc::Rc};

use garcon_base::{event_loop::spawn_started, log::Logger, subscription::Subscription};
use garcon_chats::{
    chat_list_projector::ChatListProjector,
    handoff_artifact::HandoffArtifactService,
    metadata_store::MetadataIndex,
    store::{ChatRegistry, RegistryEvent},
    token_fitting::client::TokenFittingWorker,
    transcript_export::TranscriptExportService,
    transcript_rendering::TranscriptRenderingWorker,
};
use garcon_http::{
    compose_routes::{DuplicateRoute, RouteMap, compose_routes},
    http_route_types::Route,
    rate_limit::RateLimiter,
    routes::{
        chat_export::create_chat_export_routes,
        chat_handoff_artifact::create_chat_handoff_artifact_routes,
        shares::{
            ShareApiRoutes, ShareClock, SharedPageOptions, create_share_api_routes,
            create_shared_page_routes, shared_chat_limiter,
        },
    },
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::Clock;
use garcon_ledger::view_reader::TranscriptViewReader;
use garcon_stores::{
    settings::SettingsStore,
    shares::{ShareStore, ShareStoreOptions},
};
use tokio_util::task::TaskTracker;

#[derive(Clone)]
pub(super) struct TranscriptDocuments {
    pub export: Rc<TranscriptExportService>,
    pub handoff: Rc<HandoffArtifactService>,
}

pub(crate) struct TranscriptArtifactRoutes {
    rendering: Rc<TranscriptRenderingWorker>,
    shares: Rc<ShareStore>,
    limiter: Rc<RateLimiter<ShareClock>>,
    writes: TaskTracker,
    revocation: RefCell<Option<Subscription>>,
    base_path: String,
    page: SharedPageOptions,
    clock: Rc<dyn Clock>,
}

impl TranscriptArtifactRoutes {
    pub(super) async fn open(
        workspace: &Path,
        base_path: String,
        trust_proxy: bool,
        page: SharedPageOptions,
        clock: Rc<dyn Clock>,
    ) -> ExecutorResult<Self> {
        let rendering = Rc::new(TranscriptRenderingWorker::new());
        let shares = Rc::new(ShareStore::new(
            workspace,
            ShareStoreOptions {
                clock: clock.clone(),
                ..ShareStoreOptions::new(rendering.clone())
            },
        ));
        rendering.bind_share_persistence(shares.persistence());
        shares.init().await?;
        let limiter = shared_chat_limiter(trust_proxy, clock.clone());
        Ok(Self {
            rendering,
            shares,
            limiter,
            writes: TaskTracker::new(),
            revocation: RefCell::default(),
            base_path,
            page,
            clock,
        })
    }

    pub(super) fn documents(
        &self,
        projector: &Rc<ChatListProjector>,
        reader: &Rc<TranscriptViewReader>,
        fitting: &Rc<TokenFittingWorker>,
    ) -> TranscriptDocuments {
        let export = Rc::new(TranscriptExportService::new(
            projector.clone(),
            reader.clone(),
            self.rendering.clone(),
            self.clock.clone(),
        ));
        let handoff = Rc::new(HandoffArtifactService::new(
            projector.clone(),
            reader.clone(),
            fitting.clone(),
            self.clock.clone(),
        ));
        TranscriptDocuments { export, handoff }
    }

    pub(super) fn routes(
        &self,
        registry: &Rc<ChatRegistry>,
        settings: &Rc<SettingsStore>,
        metadata: &Rc<MetadataIndex>,
        documents: &TranscriptDocuments,
        reader: &Rc<TranscriptViewReader>,
    ) -> Result<RouteMap<Route>, DuplicateRoute> {
        let shares = Rc::new(ShareApiRoutes {
            shares: self.shares.clone(),
            registry: registry.clone(),
            settings: settings.clone(),
            metadata: metadata.clone(),
            transcripts: reader.clone(),
            base_path: self.base_path.clone(),
            clock: self.clock.clone(),
            limiter: self.limiter.clone(),
            writes: self.writes.clone(),
        });
        compose_routes([
            &create_chat_export_routes(&documents.export),
            &create_chat_handoff_artifact_routes(&documents.handoff),
            &create_share_api_routes(&shares),
            &create_shared_page_routes(&shares, self.page.clone()),
        ])
    }

    pub(super) fn bind_share_revocation(
        self: &Rc<Self>,
        registry: &ChatRegistry,
        logger: Rc<dyn Logger>,
    ) {
        let artifacts = Rc::downgrade(self);
        let subscription = registry.subscribe(Rc::new(move |event| {
            if let RegistryEvent::ChatRemoved(chat, _) = event
                && let Some(artifacts) = artifacts.upgrade()
            {
                let shares = artifacts.shares.clone();
                let chat = chat.clone();
                let logger = logger.clone();
                spawn_started(artifacts.writes.track_future(async move {
                    if let Err(error) = shares.revoke_share_by_chat_id(&chat).await {
                        logger.warn(&format!(
                            "share-store: failed to revoke share on chat removal: {error}"
                        ));
                    }
                }));
            }
            Ok(())
        }));
        self.revocation.replace(Some(subscription));
    }

    pub(super) fn seal_writes(&self) {
        drop(self.revocation.borrow_mut().take());
        self.writes.close();
        self.limiter.dispose();
    }

    pub(super) async fn drain_writes(&self) {
        self.seal_writes();
        self.writes.wait().await;
    }

    pub(crate) async fn close_rendering(&self) {
        self.rendering.close_and_join().await;
    }

    pub(super) async fn close(&self) {
        self.drain_writes().await;
        self.close_rendering().await;
    }

    pub(crate) fn close_without_draining(&self) {
        self.seal_writes();
        self.rendering.close();
    }

    pub(super) fn persistence(&self) -> garcon_stores::persistence::Persistence {
        self.shares.persistence()
    }

    #[cfg(test)]
    pub(super) fn share_test_handles(&self) -> (Rc<ShareStore>, TaskTracker) {
        (self.shares.clone(), self.writes.clone())
    }

    #[cfg(test)]
    pub(super) fn rendering_for_test(&self) -> Rc<TranscriptRenderingWorker> {
        self.rendering.clone()
    }
}
