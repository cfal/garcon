use std::{error::Error, path::Path};

use garcon_contract::{
    garcon_ticket_result::TicketResultData,
    ticket_commands::{HttpTicketMutationRequest, TicketMutationPayload, TicketReadPayload},
    tickets::{
        TicketActivity, TicketBootstrap, TicketCommentView, TicketCounts, TicketDetail,
        TicketFacets, TicketPage, TicketSequencePage, TicketWriteResult,
    },
};
use garcon_stores::tickets::{
    Facet,
    contracts::{TicketAuthority, TicketCaller, TicketMutationContext},
    service::{TicketService, TicketServiceOptions},
    store::TicketStoreOptions,
};
use serde_json::Value;
use tokio::{runtime::Runtime, task::LocalSet};
use tokio_util::sync::CancellationToken;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct TestTicketService {
    service: TicketService,
    local: LocalSet,
    runtime: Runtime,
}

impl TestTicketService {
    pub fn new(path: &Path, store: TicketStoreOptions, options: TicketServiceOptions) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let local = LocalSet::new();
        let service = local
            .block_on(&runtime, TicketService::open(path, store, options))
            .unwrap();
        Self {
            service,
            local,
            runtime,
        }
    }

    pub fn store_id(&self) -> &str {
        self.service.store_id()
    }

    pub fn close(&self) {
        self.local.block_on(&self.runtime, self.service.close());
    }

    pub fn execute_http(
        &self,
        request: HttpTicketMutationRequest,
        caller: TicketCaller,
        signal: &CancellationToken,
    ) -> Result<TicketWriteResult> {
        self.local
            .block_on(
                &self.runtime,
                self.service
                    .execute_http(request, caller, signal, || Ok(())),
            )
            .map_err(Into::into)
    }

    pub fn execute(
        &self,
        payload: TicketMutationPayload,
        context: TicketMutationContext,
    ) -> Result<TicketWriteResult> {
        self.local
            .block_on(
                &self.runtime,
                self.service.write_or_replay(
                    || Ok(payload),
                    context,
                    &CancellationToken::new(),
                    || Ok(()),
                ),
            )
            .map_err(Into::into)
    }

    #[cfg_attr(
        not(unix),
        expect(
            dead_code,
            reason = "Only the Unix file-mode reopen case reads the bootstrap."
        )
    )]
    pub fn bootstrap(&self, authority: &TicketAuthority) -> Result<TicketBootstrap> {
        self.local
            .block_on(&self.runtime, async {
                self.service
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await?
                    .bootstrap(authority)
                    .await
            })
            .map_err(Into::into)
    }

    pub fn list(&self, value: &Value) -> Result<TicketPage> {
        self.local
            .block_on(&self.runtime, async {
                self.service
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await?
                    .list(value)
                    .await
            })
            .map_err(Into::into)
    }

    pub fn counts(&self, value: &Value) -> Result<TicketCounts> {
        self.local
            .block_on(&self.runtime, async {
                self.service
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await?
                    .counts(value)
                    .await
            })
            .map_err(Into::into)
    }

    pub fn read(&self, value: &Value, authority: &TicketAuthority) -> Result<TicketDetail> {
        self.local
            .block_on(&self.runtime, async {
                self.service
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await?
                    .read(value, authority)
                    .await
            })
            .map_err(Into::into)
    }

    pub fn comments(
        &self,
        value: &Value,
        authority: &TicketAuthority,
    ) -> Result<TicketSequencePage<TicketCommentView>> {
        self.local
            .block_on(&self.runtime, async {
                self.service
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await?
                    .comments(value, authority)
                    .await
            })
            .map_err(Into::into)
    }

    pub fn history(&self, value: &Value) -> Result<TicketSequencePage<TicketActivity>> {
        self.local
            .block_on(&self.runtime, async {
                self.service
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await?
                    .history(value)
                    .await
            })
            .map_err(Into::into)
    }

    pub fn facets(&self, field: Facet, prefix: &str) -> Result<TicketFacets> {
        self.local
            .block_on(&self.runtime, async {
                self.service
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await?
                    .facets(field, prefix)
                    .await
            })
            .map_err(Into::into)
    }

    pub fn read_command(
        &self,
        payload: TicketReadPayload,
        authority: &TicketAuthority,
        identity: Value,
    ) -> Result<TicketResultData> {
        self.local
            .block_on(&self.runtime, async {
                self.service
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await?
                    .read_command(payload, authority.clone(), identity)
                    .await
            })
            .map_err(Into::into)
    }
}
