use std::{future::Future, pin::Pin, rc::Rc};

use garcon_contract::{
    executors::{ExecutorId, effective_executor_id},
    preambles::render_preamble_content,
    project_resolution::{ProjectResolution, ProjectUnavailableReason},
    snippet_template::{
        SnippetTemplateError, SnippetTemplateValues, expand_scheduled_snippet_template,
        expand_snippet_template,
    },
    snippets::{
        ExpandSnippetRequest, ExpandSnippetResponse, SNIPPET_VALIDATION_ERROR_MESSAGE,
        ScheduledSnippetExpansionTarget, Snippet, SnippetArgumentsInput, SnippetDefinitionInput,
        SnippetErrorCode, SnippetExpansionContext, SnippetExpansionSource,
        SnippetsInvalidationReason, SnippetsSnapshot, normalize_expand_snippet_request,
        normalize_snippet_definition_input, snippet_template_uses_project_path,
    },
    template_tokens::runtime_template_values,
};
use garcon_js::{Clock, to_iso_string, trim};
use serde_json::Value;

use crate::{catalog_timestamp::CatalogTimestamp, preambles::store::PreambleStore};

use super::{
    Result,
    errors::SnippetDomainError,
    short_name_coordinator::{SnippetShortNameCoordinator, SnippetShortNameOwner},
    store::SnippetStore,
};
use crate::error::StoreError;

pub(crate) type InspectSnippetProject = dyn Fn(
    String,
    Option<ExecutorId>,
) -> Pin<
    Box<dyn Future<Output = Result<ProjectResolution, Box<dyn std::error::Error>>>>,
>;
pub(crate) type GetSnippetChat = dyn Fn(&str) -> Option<SnippetChat>;

pub struct SnippetChat {
    pub project_path: String,
    pub executor_id: Option<ExecutorId>,
}

pub struct SnippetService {
    pub store: Rc<SnippetStore>,
    pub preambles: Rc<PreambleStore>,
    pub short_names: Rc<SnippetShortNameCoordinator>,
    pub get_chat: Rc<GetSnippetChat>,
    pub inspect_project: Rc<InspectSnippetProject>,
    pub clock: Rc<dyn Clock>,
    pub new_id: Rc<dyn Fn() -> String>,
    pub on_invalidated: Rc<dyn Fn(SnippetsInvalidationReason)>,
}

impl SnippetService {
    pub fn snapshot(&self) -> SnippetsSnapshot {
        self.store.snapshot()
    }

    pub async fn create(
        self: &Rc<Self>,
        expected_revision: u64,
        input: &Value,
    ) -> Result<SnippetsSnapshot> {
        let definition = validate_definition(input)?;
        let now = to_iso_string(self.clock.now_ms())?;
        let snippet = Snippet {
            id: (self.new_id)(),
            definition,
            created_at: now.clone(),
            updated_at: now,
        };
        let check_name = self.check_name(snippet.definition.short_name.clone(), None);
        let store = self.store.clone();
        self.mutate(SnippetsInvalidationReason::Created, async move {
            store.create(snippet, expected_revision, check_name).await
        })
        .await
    }

    pub async fn update(
        self: &Rc<Self>,
        expected_revision: u64,
        id: &str,
        input: &Value,
    ) -> Result<SnippetsSnapshot> {
        let id = validate_id(id)?.to_owned();
        let definition = validate_definition(input)?;
        let check_name = self.check_name(definition.short_name.clone(), Some(id.clone()));
        let service = self.clone();
        self.mutate(SnippetsInvalidationReason::Updated, async move {
            let now = CatalogTimestamp::new(service.clock.now_ms())?;
            service
                .store
                .update(id, definition, now, expected_revision, check_name)
                .await
        })
        .await
    }

    pub async fn remove(
        self: &Rc<Self>,
        expected_revision: u64,
        id: &str,
    ) -> Result<SnippetsSnapshot> {
        let id = validate_id(id)?.to_owned();
        let store = self.store.clone();
        self.mutate(SnippetsInvalidationReason::Removed, async move {
            store.remove(id, expected_revision).await
        })
        .await
    }

    fn check_name(&self, name: String, id: Option<String>) -> impl FnOnce() -> Result<()> + use<> {
        let short_names = self.short_names.clone();
        move || {
            if short_names.has_conflict(&name, id.as_deref().map(SnippetShortNameOwner::Snippet)) {
                return Err(SnippetDomainError::new(
                    SnippetErrorCode::NAME_CONFLICT,
                    format!("A snippet named {name} already exists"),
                    409,
                )
                .into());
            }
            Ok(())
        }
    }

    async fn mutate(
        self: &Rc<Self>,
        reason: SnippetsInvalidationReason,
        work: impl Future<Output = Result<()>> + 'static,
    ) -> Result<SnippetsSnapshot> {
        let service = self.clone();
        self.short_names.run_mutation(async move {
            match work.await {
                Ok(()) => {
                    (service.on_invalidated)(reason);
                    Ok(service.snapshot())
                }
                Err(error) if error.snippet_committed_unknown() => {
                    (service.on_invalidated)(reason);
                    Err(SnippetDomainError::new(
                        SnippetErrorCode::CATALOG_SAVE_UNKNOWN,
                        "The snippets catalog was saved, but its durability could not be confirmed. Restart the server before further catalog changes.",
                        503,
                    ).into())
                }
                Err(error) => Err(error),
            }
        }).await
    }

    pub async fn expand(&self, input: &Value) -> Result<ExpandSnippetResponse> {
        let input = validate_expansion_request(input)?;
        let snippet = self.store.get_by_short_name(&input.short_name);
        let preamble = if snippet.is_none() {
            self.preambles
                .get_by_snippet_short_name(&input.short_name)
                .filter(|entry| {
                    !entry.definition.unavailable() && !entry.definition.content.is_empty()
                })
        } else {
            None
        };
        let needs_project_path = snippet
            .as_ref()
            .is_some_and(|entry| snippet_template_uses_project_path(&entry.definition.template));
        if snippet.is_none() && preamble.is_none() {
            return Err(SnippetDomainError::new(
                SnippetErrorCode::NOT_FOUND,
                format!("Snippet not found: {}", input.short_name),
                404,
            )
            .into());
        }
        let (project, resolved_path) = self
            .resolve_context(&input.context, needs_project_path)
            .await?;
        let chat_id = match &input.context {
            SnippetExpansionContext::Chat { chat_id }
            | SnippetExpansionContext::NewChat { chat_id, .. } => Some(chat_id.as_str()),
            SnippetExpansionContext::ScheduledPrompt { .. } => None,
        };
        let (source, source_id, source_updated_at, expanded_text) = match (snippet, preamble) {
            (Some(entry), _) => {
                let arguments = match &input.arguments {
                    SnippetArgumentsInput::Default => &entry.definition.default_arguments,
                    SnippetArgumentsInput::Value { value } => value,
                };
                let template = &entry.definition.template;
                let expanded = match chat_id {
                    Some(chat_id) => expand_snippet_template(
                        template,
                        &SnippetTemplateValues {
                            arguments,
                            project_path: &resolved_path,
                            context: &runtime_template_values(chat_id, self.clock.now_ms())?,
                        },
                    ),
                    None => expand_scheduled_snippet_template(template, arguments, &resolved_path),
                }
                .map_err(template_error)?;
                (
                    SnippetExpansionSource::Snippet,
                    entry.id,
                    entry.updated_at,
                    expanded,
                )
            }
            (None, Some(entry)) => {
                let expanded = match chat_id {
                    Some(chat_id) => render_preamble_content(
                        &entry.definition.content,
                        &runtime_template_values(chat_id, self.clock.now_ms())?,
                    )?,
                    None => entry.definition.content,
                };
                (
                    SnippetExpansionSource::Preamble,
                    entry.id,
                    entry.updated_at,
                    expanded,
                )
            }
            (None, None) => unreachable!("snippet or preamble exists"),
        };
        Ok(ExpandSnippetResponse {
            success: true,
            source,
            source_id,
            source_updated_at,
            short_name: input.short_name,
            context_project_path: project.project_path,
            context_executor_id: effective_executor_id(project.executor_id.as_deref()),
            expanded_text,
        })
    }

    async fn resolve_context(
        &self,
        context: &SnippetExpansionContext,
        needs_path: bool,
    ) -> Result<(SnippetChat, String)> {
        let (project, chat_id) = match context {
            SnippetExpansionContext::NewChat {
                project_path,
                executor_id,
                ..
            }
            | SnippetExpansionContext::ScheduledPrompt {
                target:
                    ScheduledSnippetExpansionTarget::NewChat {
                        project_path,
                        executor_id,
                    },
            } => (
                SnippetChat {
                    project_path: project_path.clone(),
                    executor_id: executor_id.as_option().cloned(),
                },
                None,
            ),
            SnippetExpansionContext::Chat { chat_id }
            | SnippetExpansionContext::ScheduledPrompt {
                target: ScheduledSnippetExpansionTarget::Chat { chat_id },
            } => {
                let mut project = (self.get_chat)(chat_id)
                    .filter(|chat| !trim(&chat.project_path).is_empty())
                    .ok_or_else(|| {
                        SnippetDomainError::new(
                            SnippetErrorCode::CHAT_NOT_FOUND,
                            "Chat not found or missing project path",
                            404,
                        )
                    })?;
                project.executor_id = Some(effective_executor_id(project.executor_id.as_deref()));
                (project, Some(chat_id))
            }
        };
        if !needs_path {
            return Ok((project, String::new()));
        }
        let resolved = self.resolve_project_path(&project).await?;
        if let Some(chat_id) = chat_id
            && !(self.get_chat)(chat_id).is_some_and(|current| {
                current.project_path == project.project_path
                    && effective_executor_id(current.executor_id.as_deref())
                        == effective_executor_id(project.executor_id.as_deref())
            })
        {
            return Err(SnippetDomainError::new(
                SnippetErrorCode::CONTEXT_CHANGED,
                "Chat project target changed during expansion",
                409,
            )
            .into());
        }
        Ok((project, resolved))
    }

    async fn resolve_project_path(&self, target: &SnippetChat) -> Result<String> {
        let path = &target.project_path;
        if trim(path).is_empty() {
            return Err(SnippetDomainError::new(
                SnippetErrorCode::PROJECT_PATH_REQUIRED,
                "Project path is required",
                400,
            )
            .into());
        }
        let reason = match (self.inspect_project)(path.clone(), target.executor_id.clone()).await? {
            ProjectResolution::Available {
                effective_project_key,
            } => return Ok(effective_project_key),
            ProjectResolution::Unavailable { reason } => reason,
        };
        let (code, message, status) = match reason {
            ProjectUnavailableReason::NotFound => (
                SnippetErrorCode::PROJECT_PATH_NOT_FOUND,
                format!("Project path not found: {path}"),
                404,
            ),
            ProjectUnavailableReason::OutsideBase => (
                SnippetErrorCode::PROJECT_PATH_OUTSIDE_BASE,
                "Project path is outside the allowed base directory".into(),
                403,
            ),
            ProjectUnavailableReason::NotADirectory => (
                SnippetErrorCode::PROJECT_PATH_NOT_DIRECTORY,
                format!("Project path is not a directory: {path}"),
                400,
            ),
            ProjectUnavailableReason::PermissionDenied => (
                SnippetErrorCode::PROJECT_PATH_INACCESSIBLE,
                format!("Project path is not accessible: {path}"),
                403,
            ),
        };
        Err(SnippetDomainError::new(code, message, status).into())
    }
}

fn template_error(error: SnippetTemplateError) -> StoreError {
    let code = match error {
        SnippetTemplateError::ExpansionTooLong(error) => error.code(),
        SnippetTemplateError::Boundary(error) => error.code(),
        SnippetTemplateError::Template(error) => return error.into(),
    };
    SnippetDomainError::new(code, error.to_string(), 422).into()
}

pub fn validate_id(id: &str) -> Result<&str, SnippetDomainError> {
    let id = trim(id);
    if id.is_empty() {
        Err(validation_error())
    } else {
        Ok(id)
    }
}

pub fn validate_definition(value: &Value) -> Result<SnippetDefinitionInput, SnippetDomainError> {
    normalize_snippet_definition_input(value).ok_or_else(validation_error)
}

pub fn validate_expansion_request(
    value: &Value,
) -> Result<ExpandSnippetRequest, SnippetDomainError> {
    normalize_expand_snippet_request(value).ok_or_else(validation_error)
}

fn validation_error() -> SnippetDomainError {
    SnippetDomainError::new(
        SnippetErrorCode::VALIDATION_FAILED,
        SNIPPET_VALIDATION_ERROR_MESSAGE,
        400,
    )
}

#[cfg(test)]
mod contract_tests;
#[cfg(test)]
pub(super) mod service_tests;
#[cfg(test)]
mod template_tests;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn mutation_and_expansion_validation_does_not_consult_a_project_or_chat() {
        assert_eq!(validate_id(" \u{feff} item ").unwrap(), "item");
        assert_eq!(validate_id(" \u{feff} ").unwrap_err().status, 400);
        let good = validate_definition(&json!({
            "shortName":"fixture", "template":"Synthetic {{arguments}}", "defaultArguments":" a\n "
        }))
        .unwrap();
        assert_eq!(good.default_arguments, " a\n ");
        let rejected = validate_definition(&json!({
            "shortName":"fixture", "template":"No argument token", "defaultArguments":"unexpected"
        }))
        .unwrap_err();
        assert_eq!(rejected.code, SnippetErrorCode::VALIDATION_FAILED);
        let rejected = validate_expansion_request(&json!({
            "shortName":"fixture", "arguments":{"type":"default"},
            "context":{"type":"chat","chatId":"not-a-chat-id"}
        }))
        .unwrap_err();
        assert_eq!(rejected.message, SNIPPET_VALIDATION_ERROR_MESSAGE);
        assert!(
            validate_expansion_request(&json!({
                "shortName":"fixture", "arguments":{"type":"default"},
                "context":{"type":"new-chat","chatId":"1234567890123456","projectPath":"/workspace"}
            }))
            .is_ok()
        );
    }
}
