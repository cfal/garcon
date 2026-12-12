use std::{error::Error, rc::Rc};

use garcon_base::{
    domain_error::{DomainError, as_domain_error},
    event_loop::spawn_started,
    keyed_lock::KeyedLock,
};
use garcon_contract::{
    chat_parent_contracts::{SetChatParentRequest, SetChatParentResponse},
    error_codes::ErrorCode,
};

use tokio_util::task::TaskTracker;

use crate::store::{ChatRegistry, ReconciledDurability, RegistryDurability, RegistryError};

pub struct ChatParentMutationService {
    registry: Rc<ChatRegistry>,
    mutation_lock: Rc<KeyedLock>,
    writes: TaskTracker,
}

pub type ChatParentAuthority = Rc<dyn Fn() -> Result<(), DomainError>>;

impl ChatParentMutationService {
    pub fn new(registry: Rc<ChatRegistry>, mutation_lock: Rc<KeyedLock>) -> Self {
        Self {
            registry,
            mutation_lock,
            writes: TaskTracker::new(),
        }
    }

    pub async fn drain(&self) {
        self.writes.close();
        self.writes.wait().await;
    }

    pub async fn set(
        &self,
        input: SetChatParentRequest,
    ) -> Result<SetChatParentResponse, Box<dyn Error>> {
        self.set_with_authority(input, None).await
    }

    pub async fn set_with_authority(
        &self,
        input: SetChatParentRequest,
        authority: Option<ChatParentAuthority>,
    ) -> Result<SetChatParentResponse, Box<dyn Error>> {
        let registry = self.registry.clone();
        let lock = self.mutation_lock.clone();
        spawn_started(self.writes.track_future(async move {
            let child_key = format!("chat:{}", input.chat_id);
            let parent_key = input.parent_chat_id.as_ref().map(|id| format!("chat:{id}"));
            let mut keys = vec![child_key.as_str()];
            if let Some(key) = parent_key.as_deref() {
                keys.push(key);
            }
            lock.run_exclusive_many(&keys, || set_locked(registry, input, authority))
                .await
        }))
        .await
        .map_err(|error| save_failed(Box::new(error)))?
    }
}

async fn set_locked(
    registry: Rc<ChatRegistry>,
    input: SetChatParentRequest,
    authority: Option<ChatParentAuthority>,
) -> Result<SetChatParentResponse, Box<dyn Error>> {
    if let Some(check) = &authority {
        check()?;
    }
    let durability = registry.reconcile_unknown_durability(&input.chat_id).await;
    match durability {
        ReconciledDurability::Unavailable => return Err(not_found().into()),
        ReconciledDurability::StillUnknown => return Err(save_unknown().into()),
        ReconciledDurability::Confirmed => {}
    }
    let result = registry
        .set_delegation_parent_with_authority(&input.chat_id, input.parent_chat_id, authority)
        .await
        .map_err(registry_failure)?
        .ok_or_else(not_found)?;
    if result.durability == RegistryDurability::Unknown {
        return Err(save_unknown().into());
    }
    Ok(SetChatParentResponse {
        success: true,
        chat_id: input.chat_id,
        parent_chat_id: result.entry.entry.parent_chat_id,
        changed: result.changed,
    })
}

fn registry_failure(error: RegistryError) -> Box<dyn Error> {
    if matches!(error, RegistryError::DurabilityUnknown(_)) {
        return save_unknown().into();
    }
    let error = error.into_cause();
    if as_domain_error(error.as_ref()).is_some() {
        error
    } else {
        save_failed(error).into()
    }
}

fn not_found() -> DomainError {
    DomainError::new(
        ErrorCode::SESSION_NOT_FOUND,
        "Session not found",
        404,
        false,
    )
}

fn save_unknown() -> DomainError {
    DomainError::new(
        ErrorCode::CHAT_PARENT_SAVE_UNKNOWN,
        "The parent save may have completed. Inspect the chat before explicitly trying again.",
        503,
        false,
    )
}

fn save_failed(cause: Box<dyn Error>) -> DomainError {
    DomainError::new(
        ErrorCode::CHAT_PARENT_SAVE_FAILED,
        "Chat parent could not be saved",
        503,
        true,
    )
    .with_cause(cause)
}
