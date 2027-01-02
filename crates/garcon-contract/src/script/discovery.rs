use super::{SCRIPT_MAX_VALUE_BYTES, present, script_fits_encoded};
use crate::{
    chat_activity::ChatRunOutcome,
    chat_id::ChatId,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::ChatProcessingPhase,
    executors::is_executor_id_text,
    preambles::PreambleScope,
    safe_id::is_safe_id_text,
    workspace_reads::ChatCatalogItem,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptAnswerReceipt {
    pub chat_id: ChatId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptAnswerPermission {
    pub chat_id: ChatId,
    pub request_id: String,
    pub decision: ScriptDecision,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptDecision {
    Allow,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptAnswerQuestion {
    pub chat_id: ChatId,
    pub request_id: String,
    pub answers: Vec<ScriptQuestionAnswer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptQuestionAnswer {
    pub question_id: String,
    pub option_ids: Vec<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub text: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub notes: Option<String>,
}

fn valid_page(limit: Option<u32>) -> bool {
    limit.is_none_or(|n| (1..=100).contains(&n))
}

fn endpoint(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptChatStatus {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub chat_id: Option<ChatId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptListAgents {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub limit: Option<u32>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub offset: Option<u32>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub executor_id: Option<String>,
}

impl ScriptListAgents {
    pub fn is_valid(&self) -> bool {
        valid_page(self.limit) && self.executor_id.as_deref().is_none_or(is_executor_id_text)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptListModels {
    pub agent_id: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub endpoint_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub limit: Option<u32>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub offset: Option<u32>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub executor_id: Option<String>,
}

impl ScriptListModels {
    pub fn is_valid(&self) -> bool {
        valid_page(self.limit)
            && is_safe_id_text(&self.agent_id)
            && self.provider_id.as_deref().is_none_or(is_safe_id_text)
            && self.endpoint_id.as_deref().is_none_or(endpoint)
            && self.executor_id.as_deref().is_none_or(is_executor_id_text)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptListPreambles {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub limit: Option<u32>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub offset: Option<u32>,
}

impl ScriptListPreambles {
    pub fn is_valid(&self) -> bool {
        valid_page(self.limit)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptAgentItem {
    pub agent_id: String,
    pub label: String,
    pub permission_modes: Vec<PermissionMode>,
    pub reasoning_efforts: Vec<ThinkingMode>,
    pub default_model: String,
    pub supports_steering: bool,
    pub supports_fork: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptModelItem {
    pub model: String,
    pub label: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_name: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub endpoint_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptPreambleItem {
    pub kind: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub alias: Option<String>,
    pub id: String,
    pub title: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub groups: Option<Vec<String>>,
    pub scope: ScriptPreambleScope,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ScriptPreambleScope {
    Global,
    ProjectPaths { rules: Vec<ScriptPreambleScopeRule> },
}

impl ScriptPreambleScope {
    pub fn for_executor(scope: PreambleScope, executor_id: &str) -> Self {
        match scope {
            PreambleScope::Global => Self::Global,
            PreambleScope::ProjectPaths { rules } => Self::ProjectPaths {
                rules: rules
                    .into_iter()
                    .filter(|rule| {
                        crate::executors::effective_executor_id(rule.executor_id.as_deref())
                            == executor_id
                    })
                    .map(|rule| ScriptPreambleScopeRule {
                        project_path: rule.project_path,
                        include_nested: rule.include_nested,
                        executor_id: rule.executor_id.as_deref().map(str::to_owned),
                    })
                    .collect(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptPreambleScopeRule {
    pub project_path: String,
    pub include_nested: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptListPreamblesResult {
    pub items: Vec<ScriptPreambleItem>,
    pub total: usize,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub next_offset: Option<u32>,
}

impl ScriptListPreamblesResult {
    pub fn is_valid(&self) -> bool {
        self.items.len() <= 100
            && self.items.iter().all(|item| {
                !item.id.is_empty()
                    && matches!(item.kind.as_str(), "text" | "script")
                    && item
                        .alias
                        .as_deref()
                        .is_none_or(crate::snippets::valid_alias)
                    && item.groups.as_ref().is_none_or(|groups| {
                        !groups.is_empty() && groups.iter().all(|group| !group.is_empty())
                    })
            })
            && script_fits_encoded(self, SCRIPT_MAX_VALUE_BYTES)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptChatItem {
    #[serde(
        rename = "ref",
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub reference: Option<String>,
    pub chat_id: ChatId,
    pub executor_id: String,
    pub title: String,
    pub agent_id: String,
    pub project_path: String,
    pub phase: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_turn: Option<ChatRunOutcome>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_chat_id: Option<ChatId>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub model: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub endpoint_id: Option<String>,
    pub tags: Vec<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub created_at: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_activity_at: Option<String>,
    pub pinned: bool,
    pub unread: bool,
    pub archived: bool,
}

impl ScriptChatItem {
    pub fn from_catalog(
        item: ChatCatalogItem,
        processing_phase: Option<ChatProcessingPhase>,
        last_outcome: Option<ChatRunOutcome>,
    ) -> Self {
        let non_empty = |value: Option<String>| value.filter(|text| !text.is_empty());
        Self {
            reference: None,
            chat_id: item.chat_id,
            executor_id: item.executor_id,
            title: item.title,
            agent_id: item.agent_id,
            project_path: item.project_path,
            phase: script_chat_phase(processing_phase).to_owned(),
            last_turn: script_last_turn(processing_phase, last_outcome),
            parent_chat_id: item.parent_chat_id,
            model: non_empty(item.model),
            provider_id: non_empty(item.provider_id),
            endpoint_id: non_empty(item.endpoint_id),
            tags: item.tags,
            created_at: non_empty(item.created_at),
            last_activity_at: non_empty(item.last_activity_at),
            pinned: item.is_pinned,
            unread: item.is_unread,
            archived: item.is_archived,
        }
    }
}

pub fn script_chat_phase(phase: Option<ChatProcessingPhase>) -> &'static str {
    match phase {
        None => "idle",
        Some(ChatProcessingPhase::Running) => "running",
        Some(ChatProcessingPhase::Stopping) => "stopping",
        Some(ChatProcessingPhase::Reconnecting) => "reconnecting",
    }
}

pub fn script_last_turn(
    phase: Option<ChatProcessingPhase>,
    outcome: Option<ChatRunOutcome>,
) -> Option<ChatRunOutcome> {
    outcome.filter(|outcome| phase.is_none() && *outcome != ChatRunOutcome::Finished)
}

pub fn valid_chat_phase(phase: &str) -> bool {
    matches!(phase, "idle" | "running" | "stopping" | "reconnecting")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptChatListPage {
    pub items: Vec<ScriptChatItem>,
    pub total: u64,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptChatStatusResult {
    pub chat_id: ChatId,
    pub executor_id: String,
    pub agent_id: String,
    pub phase: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_turn: Option<ChatRunOutcome>,
    pub queue_count: usize,
    pub queue_paused: bool,
    pub pending_requests: Vec<ScriptPendingRequest>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScriptPendingRequest {
    Permission {
        request_id: String,
        tool: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        input: String,
    },
    Question {
        request_id: String,
        questions: Vec<ScriptQuestion>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptQuestion {
    pub question_id: String,
    pub text: String,
    pub multiple: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
    pub free_text: bool,
    pub notes: bool,
    pub options: Vec<ScriptQuestionOption>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptQuestionOption {
    pub option_id: String,
    pub label: String,
}

impl ScriptChatStatusResult {
    pub fn is_valid(&self) -> bool {
        valid_chat_phase(&self.phase)
            && !self.executor_id.is_empty()
            && is_safe_id_text(&self.agent_id)
            && script_fits_encoded(self, SCRIPT_MAX_VALUE_BYTES)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptListAgentsResult {
    pub executor_id: String,
    pub items: Vec<ScriptAgentItem>,
    pub total: usize,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub next_offset: Option<u32>,
}

impl ScriptListAgentsResult {
    pub fn is_valid(&self) -> bool {
        !self.executor_id.is_empty()
            && self.items.len() <= 100
            && self.items.iter().all(|i| is_safe_id_text(&i.agent_id))
            && script_fits_encoded(self, SCRIPT_MAX_VALUE_BYTES)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptListModelsResult {
    pub executor_id: String,
    pub items: Vec<ScriptModelItem>,
    pub total: usize,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub unavailable: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub next_offset: Option<u32>,
}

impl ScriptListModelsResult {
    pub fn is_valid(&self) -> bool {
        !self.executor_id.is_empty()
            && self.unavailable.as_ref().is_none_or(|reason| {
                self.total == 0
                    && self.items.is_empty()
                    && self.next_offset.is_none()
                    && !reason.is_empty()
                    && reason.len() <= 256
            })
            && self.items.len() <= 100
            && self.items.iter().all(|i| {
                !i.model.is_empty()
                    && i.provider_id.as_deref().is_none_or(is_safe_id_text)
                    && i.endpoint_id.as_deref().is_none_or(endpoint)
            })
            && script_fits_encoded(self, SCRIPT_MAX_VALUE_BYTES)
    }
}

pub type SnippetGroups = std::collections::BTreeMap<String, Vec<String>>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnippetReceipt {
    pub id: String,
    pub title: String,
    pub alias: Option<String>,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnippetEntry {
    #[serde(flatten)]
    pub receipt: SnippetReceipt,
    pub kind: crate::script_permissions::SnippetKind,
    pub content: String,
    pub default_arguments: Option<String>,
    pub groups: SnippetGroups,
    pub automatic: bool,
    pub built_in: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ScriptCheck {
    Valid {
        ok: bool,
        bytes: usize,
        name: String,
        groups: SnippetGroups,
    },
    Invalid {
        ok: bool,
        error: String,
        line: Option<usize>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json};

    #[test]
    fn idle_status_omits_turn_and_rejects_oversize() {
        let expected = json!({"chat_id":"1796000000000500","agent_id":"test","executor_id":"local","phase":"idle","queue_count":0,"queue_paused":false,"pending_requests":[]});
        let mut status: ScriptChatStatusResult = from_value(expected.clone()).unwrap();
        assert!(status.is_valid());
        assert_eq!(json!(status), expected);
        let failed = Some(ChatRunOutcome::Failed);
        let running = Some(ChatProcessingPhase::Running);
        assert_eq!(script_last_turn(running, failed), None);
        status.last_turn = script_last_turn(None, failed);
        assert_eq!(json!(status)["last_turn"], "failed");
        status.agent_id = "x".repeat(SCRIPT_MAX_VALUE_BYTES);
        assert!(!status.is_valid());
    }

    #[test]
    fn strict_discovery_options() {
        assert_eq!(
            from_value::<ScriptChatStatus>(json!({})).unwrap().chat_id,
            None
        );
        for invalid in [
            json!({"chat_id":null}),
            json!({"chat_id":"bad"}),
            json!({"executor_id":"local"}),
        ] {
            assert!(from_value::<ScriptChatStatus>(invalid).is_err());
        }
        for n in [0, 101] {
            assert!(
                !from_value::<ScriptListAgents>(json!({"limit":n}))
                    .unwrap()
                    .is_valid()
            );
        }
        assert!(from_value::<ScriptListAgents>(json!({"executor_id":null})).is_err());
        assert!(
            from_value::<ScriptListAgents>(json!({"executor_id":"local"}))
                .unwrap()
                .is_valid()
        );
        assert!(
            !from_value::<ScriptListAgents>(json!({"executor_id":"../bad"}))
                .unwrap()
                .is_valid()
        );
        assert!(
            from_value::<ScriptListModels>(
                json!({"agent_id":"codex","executor_id":"local","limit":5})
            )
            .unwrap()
            .is_valid()
        );
        assert!(from_value::<ScriptListModels>(json!({})).is_err());
        assert!(
            !from_value::<ScriptListModels>(json!({"agent_id":"codex","endpoint_id":"../bad"}))
                .unwrap()
                .is_valid()
        );
        assert!(
            from_value::<ScriptListModels>(json!({"agent_id":"codex","limit":100,"offset":0}))
                .unwrap()
                .is_valid()
        );
    }

    #[test]
    fn list_preambles_inputs_are_strict() {
        assert!(
            !from_value::<ScriptListPreambles>(json!({"limit":0}))
                .unwrap()
                .is_valid()
        );
    }

    #[test]
    fn chat_item_from_catalog_omits_empty_fields_and_renames_flags() {
        let catalog: ChatCatalogItem = serde_json::from_value(json!({
            "chatId":"1700000000000001","executorId":"local","parentChatId":null,"lineage":null,
            "title":"Title","projectPath":"/p","agentId":"shell","model":"","providerId":null,
            "endpointId":null,"tags":[],"createdAt":null,"lastActivityAt":null,
            "isPinned":false,"isArchived":true,"isProcessing":false,"isUnread":false
        }))
        .unwrap();
        let item = ScriptChatItem::from_catalog(catalog, None, Some(ChatRunOutcome::Finished));
        let value = serde_json::to_value(&item).unwrap();
        assert_eq!(value["pinned"], json!(false));
        assert_eq!(value["archived"], json!(true));
        assert_eq!(value["unread"], json!(false));
        assert_eq!(value["tags"], json!([]));
        assert_eq!(value["project_path"], json!("/p"));
        assert_eq!(value["phase"], json!("idle"));
        for absent in [
            "ref",
            "last_turn",
            "turn_id",
            "model",
            "provider_id",
            "endpoint_id",
            "created_at",
            "last_activity_at",
            "parent_chat_id",
            "is_archived",
            "processing_phase",
        ] {
            assert!(value.get(absent).is_none(), "{absent}: {value}");
        }
        assert!(valid_chat_phase(&item.phase));
    }

    #[test]
    fn preamble_scope_uses_snake_case_rule_keys_and_omits_absent_executor() {
        let local_scope: PreambleScope = serde_json::from_value(json!({
            "type":"project-paths","rules":[{"projectPath":"/local","includeNested":true},{"projectPath":"/private","includeNested":false,"executorId":"22222222-2222-4222-8222-222222222222"}]
        }))
        .unwrap();
        let remote_scope: PreambleScope = serde_json::from_value(json!({
            "type":"project-paths","rules":[{"projectPath":"/remote","includeNested":false,"executorId":"22222222-2222-4222-8222-222222222222"}]
        }))
        .unwrap();
        assert_eq!(
            serde_json::to_value(ScriptPreambleScope::for_executor(local_scope, "local")).unwrap(),
            json!({"type":"project-paths","rules":[{"project_path":"/local","include_nested":true}]})
        );
        assert_eq!(
            serde_json::to_value(ScriptPreambleScope::for_executor(
                remote_scope,
                "22222222-2222-4222-8222-222222222222"
            ))
            .unwrap(),
            json!({"type":"project-paths","rules":[{"project_path":"/remote","include_nested":false,"executor_id":"22222222-2222-4222-8222-222222222222"}]})
        );
        assert_eq!(
            serde_json::to_value(ScriptPreambleScope::for_executor(
                PreambleScope::Global,
                "local"
            ))
            .unwrap(),
            json!({"type":"global"})
        );
        let result = ScriptListPreamblesResult {
            items: vec![ScriptPreambleItem {
                alias:Some("example".into()),kind:"script".into(),
                id: "11111111-1111-4111-8111-111111111111".into(),
                title: "Scope".into(),
                description: None,
                groups: Some(vec!["default".into()]),
                scope: ScriptPreambleScope::for_executor(
                    serde_json::from_value::<PreambleScope>(json!({
                        "type":"project-paths","rules":[{"projectPath":"/local","includeNested":true}]
                    }))
                    .unwrap(), "local",
                ),
                is_default: false,
            }],
            total: 1,
            next_offset: None,
        };
        let wire = serde_json::to_string(&result).unwrap();
        let decoded: ScriptListPreamblesResult = garcon_js::json::from_str(&wire).unwrap();
        assert_eq!(decoded, result);
        assert!(decoded.is_valid());
    }
}
