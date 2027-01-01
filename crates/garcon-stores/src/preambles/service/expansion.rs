use super::{
    PreambleDomainError, PreambleErrorCode, PreambleService, Result, resolve_project_path,
};
use garcon_contract::{
    executors::{ExecutorId, effective_executor_id, is_executor_id_text},
    preambles::{
        ExpandPreambleRequest, ExpandPreambleResponse, PreambleExpansionContext as Context,
        split_preamble_reference,
    },
    snippet_template::{
        SnippetTemplateValues, expand_scheduled_snippet_template, expand_snippet_template,
    },
    snippets::{
        SNIPPET_ARGUMENTS_MAX_LENGTH, ScheduledSnippetExpansionTarget as Target,
        SnippetArgumentsInput, snippet_template_uses_arguments, snippet_template_uses_chat_id,
        snippet_template_uses_project_path,
    },
    template_tokens::runtime_template_values,
};
use garcon_js::{OptionalNullable, trim, utf16};

type Project = (String, OptionalNullable<ExecutorId>);

fn invalid(message: impl Into<String>) -> PreambleDomainError {
    PreambleDomainError::new(PreambleErrorCode::VALIDATION_FAILED, message, 400)
}

impl PreambleService {
    pub async fn expand(
        &self,
        input: serde_json::Value,
        cli_origin: Option<&str>,
        get_chat: impl Fn(&str) -> Option<Project>,
    ) -> Result<ExpandPreambleResponse> {
        let request: ExpandPreambleRequest = serde_json::from_value(input)
            .map_err(|_| invalid("Invalid prompt expansion request"))?;
        let allowed = match &request.context {
            Context::Cli {
                chat_id,
                project_path,
            } => chat_id.is_none() || project_path.is_none(),
            _ => cli_origin.is_none(),
        };
        if !allowed {
            return Err(invalid("Invalid prompt expansion request").into());
        }
        let name = &request.id;
        if name.contains(':') || split_preamble_reference(name).is_none() {
            return Err(invalid("Expected a prompt alias or UUID").into());
        }
        let entry = self
            .store
            .resolve_reference(name)
            .and_then(|id| self.store.entry(&id))
            .ok_or_else(|| PreambleDomainError::unknown_reference(name))?;
        let prompt = &entry.definition;
        if entry.is_script() {
            return Err(invalid("Scripts cannot be expanded as prompts").into());
        }
        if prompt.unavailable() {
            return Err(invalid("This prompt is unavailable").into());
        }
        let arguments = match &request.arguments {
            SnippetArgumentsInput::Default if !snippet_template_uses_arguments(&prompt.content) => {
                ""
            }
            SnippetArgumentsInput::Default => {
                prompt.default_arguments.as_deref().unwrap_or_default()
            }
            SnippetArgumentsInput::Value { value }
                if utf16::len(value) <= SNIPPET_ARGUMENTS_MAX_LENGTH =>
            {
                value
            }
            _ => return Err(invalid("Prompt arguments are too long").into()),
        };
        let template = &prompt.content;
        let (project, path) = self
            .expansion_project(
                &request.context,
                cli_origin,
                snippet_template_uses_project_path(template),
                get_chat,
            )
            .await?;
        let expanded_text = expand(
            template,
            arguments,
            &path,
            &request.context,
            self.clock.now_ms(),
        )?;
        Ok(ExpandPreambleResponse {
            success: true,
            source_id: entry.id,
            source_updated_at: entry.updated_at,
            context_project_path: project.0,
            context_executor_id: effective_executor_id(project.1.as_option().map(String::as_str)),
            expanded_text,
        })
    }

    async fn expansion_project(
        &self,
        context: &Context,
        cli_origin: Option<&str>,
        needs_path: bool,
        get_chat: impl Fn(&str) -> Option<Project>,
    ) -> Result<(Project, String)> {
        let (project, chat) = match context {
            Context::NewChat {
                project_path,
                executor_id,
                ..
            }
            | Context::ScheduledPrompt {
                target:
                    Target::NewChat {
                        project_path,
                        executor_id,
                    },
            } => {
                if trim(project_path).is_empty()
                    || executor_id
                        .as_option()
                        .is_some_and(|id| !is_executor_id_text(id))
                {
                    return Err(invalid("Invalid project path or executor").into());
                }
                ((project_path.clone(), executor_id.clone()), None)
            }
            Context::Chat { chat_id }
            | Context::ScheduledPrompt {
                target: Target::Chat { chat_id },
            }
            | Context::Cli {
                chat_id: Some(chat_id),
                ..
            } => {
                let project = get_chat(chat_id).ok_or_else(|| {
                    PreambleDomainError::new(PreambleErrorCode::NOT_FOUND, "Chat not found", 404)
                })?;
                (project, Some(chat_id))
            }
            Context::Cli { project_path, .. } => (
                (
                    project_path.clone().unwrap_or_default(),
                    cli_origin.map(str::to_owned).into(),
                ),
                None,
            ),
        };
        if !needs_path {
            return Ok((project, String::new()));
        }
        if trim(&project.0).is_empty() {
            return Err(invalid("A project path is required for {{project_path}}").into());
        }
        let path = resolve_project_path(
            self.inspect_project.as_ref(),
            project.0.clone(),
            project.1.clone(),
        )
        .await?;
        if let Some(id) = chat
            && get_chat(id).as_ref() != Some(&project)
        {
            return Err(PreambleDomainError::new(
                PreambleErrorCode::REVISION_CONFLICT,
                "Chat project changed during expansion",
                409,
            )
            .into());
        }
        Ok((project, path))
    }
}

fn expand(
    template: &str,
    arguments: &str,
    path: &str,
    context: &Context,
    now: i64,
) -> Result<String> {
    let appended;
    let template = if !arguments.is_empty() && !snippet_template_uses_arguments(template) {
        appended = format!("{template}\n\n{{{{arguments}}}}");
        &appended
    } else {
        template
    };
    let id = match context {
        Context::Chat { chat_id } | Context::NewChat { chat_id, .. } => Some(chat_id.as_str()),
        Context::ScheduledPrompt { .. } => None,
        Context::Cli { chat_id, .. } => {
            if chat_id.is_none() && snippet_template_uses_chat_id(template) {
                return Err(invalid("A chat ID is required for {{chat_id}}").into());
            }
            Some(chat_id.as_ref().map_or("", |id| id.as_str()))
        }
    };
    match id {
        Some(id) => expand_snippet_template(
            template,
            &SnippetTemplateValues {
                arguments,
                project_path: path,
                context: &runtime_template_values(id, now)?,
            },
        ),
        None => expand_scheduled_snippet_template(template, arguments, path),
    }
    .map_err(|error| invalid(error.to_string()).into())
}
