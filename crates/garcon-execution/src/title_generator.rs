//! Ports `legacy/server/controller/chats/title-generator.ts`.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::{
    domain_error::DomainError,
    event_loop::microtask_hop,
    log::{Logger, create_logger},
};
use garcon_contract::error_codes::ErrorCode;
use garcon_js::trim;
use garcon_stores::settings::LocalSettingsStore;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::{
    generation_services::{GenerationQuery, GenerationUiSettings, query_options},
    title_model::{
        TITLE_MODEL_UNAVAILABLE_MESSAGE, TitleModelDiscovery, TitleModelUse,
        resolve_automatic_title_model_query, resolve_on_demand_title_model_query,
    },
    types::ExecutionOperationResult,
};

const TITLE_GENERATION_SOURCE_MAX_CHARS: usize = 32_000;
const TITLE_GENERATION_PROMPT: &str = concat!(
    "### Task:\n",
    "Generate a concise, 2-5 word title with a leading emoji icon summarizing the chat history.\n",
    "### Guidelines:\n",
    "- The title should clearly represent the main theme or subject of the conversation.\n",
    "- Use emojis that enhance understanding of the topic, but avoid quotation marks or special formatting.\n",
    "- Prefer a specific subject-related emoji over a generic emoji.\n",
    "- Write the title in the chat's primary language; default to English if multilingual.\n",
    "- Prioritize accuracy over excessive creativity; keep it clear and simple.\n",
    "- Your entire response must consist solely of the title, without any introductory or concluding text.\n",
    "- The output must be a single line without any markdown code fences or other encapsulating text.\n",
    "- Ensure no conversational text, affirmations, or explanations precede or follow the title, as this will cause direct parsing failure.\n",
    "### Examples:\n",
    "\u{1f4c8} Stock Market Trends\n",
    "\u{1f36a} Perfect Chocolate Chip Recipe\n",
    "\u{1f3b5} Evolution of Music Streaming\n",
    "\u{1f3e0} Remote Work Productivity Tips\n",
    "\u{1fa7a} Artificial Intelligence in Healthcare\n",
    "\u{1f3ae} Video Game Development Insights\n",
    "### Recently Used Emojis to Avoid When Another Accurate Emoji Is Available:\n",
    "{RECENT_TITLE_ICONS}\n",
    "### Chat History:\n",
    "<chat_history>\n",
    "{USER_PROMPT}\n",
    "</chat_history>",
);

pub trait RecentTitleIconSource {
    fn recent_icons(&self) -> Vec<String>;
}

#[async_trait(?Send)]
pub trait TitleGenerationSettings: GenerationUiSettings {
    fn chat_name(&self, chat_id: &str) -> Option<String>;
    async fn set_title(&self, chat_id: &str, title: &str) -> ExecutionOperationResult<()>;
    async fn set_title_if_absent(
        &self,
        chat_id: &str,
        title: &str,
    ) -> ExecutionOperationResult<bool>;
}

#[async_trait(?Send)]
impl TitleGenerationSettings for LocalSettingsStore {
    fn chat_name(&self, chat_id: &str) -> Option<String> {
        LocalSettingsStore::chat_name(self, chat_id)
    }
    async fn set_title(&self, chat_id: &str, title: &str) -> ExecutionOperationResult<()> {
        self.set_session_name(chat_id, title).await?;
        Ok(())
    }
    async fn set_title_if_absent(
        &self,
        chat_id: &str,
        title: &str,
    ) -> ExecutionOperationResult<bool> {
        self.set_session_name_if_absent(chat_id, title).await
    }
}

pub struct TitleGenerator {
    pub discovery: Rc<dyn TitleModelDiscovery>,
    pub query: Rc<dyn GenerationQuery>,
    pub settings: Rc<dyn TitleGenerationSettings>,
    pub recent_icons: Rc<dyn RecentTitleIconSource>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateChatTitleResult {
    pub chat_id: String,
    pub title: String,
}

#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct TitleGenerationError(pub DomainError);

impl TitleGenerationError {
    fn new(code: ErrorCode, message: &str, status: u16, retryable: bool) -> Self {
        Self(DomainError::new(code, message, status, retryable))
    }
}

fn title_prefix(text: &str, max: usize) -> String {
    let units: Vec<_> = text.encode_utf16().take(max).collect();
    String::from_utf16_lossy(&units)
}

fn normalize_title(text: &str) -> String {
    let mut compact = String::new();
    let mut space = false;
    for character in text.trim_matches(['"', '\'', '`']).chars() {
        if trim(character.encode_utf8(&mut [0; 4])).is_empty() {
            space = !compact.is_empty();
        } else {
            if space {
                compact.push(' ');
                space = false;
            }
            compact.push(character);
        }
    }
    title_prefix(&compact, 120)
}

fn build_title_generation_prompt(source: &str, recent: &[String]) -> String {
    let icons = if recent.is_empty() {
        "None".into()
    } else {
        recent.join(" ")
    };
    TITLE_GENERATION_PROMPT
        .replacen("{RECENT_TITLE_ICONS}", &icons, 1)
        .replacen("{USER_PROMPT}", source, 1)
}

impl TitleGenerator {
    pub async fn maybe_generate_chat_title(
        &self,
        chat_id: &str,
        first_prompt: &str,
        signal: Option<&CancellationToken>,
    ) {
        if signal.is_some_and(CancellationToken::is_cancelled) {
            return;
        }
        let _ = self
            .run(chat_id, first_prompt, TitleModelUse::Automatic, signal)
            .await;
    }

    pub async fn generate_chat_title_from_message(
        &self,
        chat_id: &str,
        message: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<GenerateChatTitleResult, TitleGenerationError> {
        self.run(chat_id, message, TitleModelUse::OnDemand, signal)
            .await?
            .ok_or_else(|| {
                TitleGenerationError::new(
                    ErrorCode::TITLE_GENERATION_EMPTY,
                    "Title generation needs a non-empty message.",
                    400,
                    false,
                )
            })
    }

    async fn run(
        &self,
        chat_id: &str,
        source_text: &str,
        usage: TitleModelUse,
        signal: Option<&CancellationToken>,
    ) -> Result<Option<GenerateChatTitleResult>, TitleGenerationError> {
        let source = title_prefix(trim(source_text), TITLE_GENERATION_SOURCE_MAX_CHARS);
        if source.is_empty() {
            return Ok(None);
        }
        let shutdown = if usage == TitleModelUse::Automatic {
            signal
        } else {
            None
        };
        let outcome: ExecutionOperationResult<_> = async {
            let ui = self.settings.ui_settings();
            microtask_hop().await;
            let model = match usage {
                TitleModelUse::Automatic => {
                    resolve_automatic_title_model_query(
                        self.discovery.clone(),
                        &ui["chatTitle"],
                        signal,
                    )
                    .await
                }
                TitleModelUse::OnDemand => {
                    resolve_on_demand_title_model_query(
                        self.discovery.clone(),
                        &ui["chatTitle"],
                        signal,
                    )
                    .await
                }
            };
            if shutdown.is_some_and(CancellationToken::is_cancelled) {
                return Ok(None);
            }
            let Some(query) = model? else {
                return if usage == TitleModelUse::Automatic {
                    Ok(None)
                } else {
                    Err(TitleGenerationError::new(
                        ErrorCode::TITLE_GENERATION_UNAVAILABLE,
                        TITLE_MODEL_UNAVAILABLE_MESSAGE,
                        409,
                        false,
                    )
                    .into())
                };
            };
            if usage == TitleModelUse::Automatic
                && self
                    .settings
                    .chat_name(chat_id)
                    .is_some_and(|title| !title.is_empty())
            {
                return Ok(None);
            }
            let prompt = build_title_generation_prompt(&source, &self.recent_icons.recent_icons());
            let options = query_options(&query.selection, &query.signal);
            let response = self.query.run(&prompt, &options);
            let title = if let Some(shutdown) = shutdown {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => return Ok(None),
                    title = response => title?,
                }
            } else {
                response.await?
            };
            let title = normalize_title(&title);
            if title.is_empty() {
                return if usage == TitleModelUse::Automatic {
                    Ok(None)
                } else {
                    Err(TitleGenerationError::new(
                        ErrorCode::TITLE_GENERATION_EMPTY,
                        "Title generation returned an empty title.",
                        422,
                        true,
                    )
                    .into())
                };
            }
            if usage == TitleModelUse::Automatic {
                if !self.settings.set_title_if_absent(chat_id, &title).await? {
                    return Ok(None);
                }
            } else {
                self.settings.set_title(chat_id, &title).await?;
            }
            Ok(Some(GenerateChatTitleResult {
                chat_id: chat_id.into(),
                title,
            }))
        }
        .await;
        match outcome {
            Ok(result) => Ok(result),
            Err(error) if usage == TitleModelUse::Automatic => {
                create_logger("chats:title-generator")
                    .warn(&format!("chat-title: generation failed: {error}"));
                Ok(None)
            }
            Err(error) => Err(error.downcast::<TitleGenerationError>().map_or_else(
                |_| {
                    TitleGenerationError::new(
                        ErrorCode::TITLE_GENERATION_FAILED,
                        "Title generation failed.",
                        502,
                        true,
                    )
                },
                |error| *error,
            )),
        }
    }
}
