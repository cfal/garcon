use std::{
    collections::{BTreeMap, HashSet},
    fmt,
    sync::{Arc, LazyLock},
};

use garcon_js::{
    OptionalNullable, clock::to_iso_string, date_parse::date_parse, is_safe_integer,
    json::as_number, trim, utf16,
};
use regex::Regex;
use serde::{Deserialize, Serialize, ser::SerializeStruct};
use serde_json::{Map, Value};

use crate::{
    agents::{AgentId, is_agent_id},
    executors::{ExecutorId, LOCAL_EXECUTOR_ID, parse_executor_id},
    js_safe_u64::JsSafeU64,
    script_library::{Library, parse_library, valid_group},
    snippets::is_snippet_short_name,
    strict_json,
    tags::normalize_tag_slug,
    template_tokens::{
        RUNTIME_TEMPLATE_VARIABLES, RuntimeTemplateValues, TemplateExpansionError, expand_template,
    },
};

pub const PREAMBLE_MAX_COUNT: usize = 100;
pub const PREAMBLE_TITLE_MAX_CODE_POINTS: usize = 120;
pub const PREAMBLE_CONTENT_MAX_LENGTH: usize = 32_000;
pub const PREAMBLE_COMBINED_MAX_LENGTH: usize = 64_000;
pub const PREAMBLE_PATH_RULE_MAX_COUNT: usize = 32;
pub(crate) const PREAMBLE_AGENT_FILTER_MAX_COUNT: usize = 32;
pub(crate) const PREAMBLE_TAG_FILTER_MAX_COUNT: usize = 32;
pub(crate) const PREAMBLE_TAG_MAX_CODE_POINTS: usize = 64;
pub const PREAMBLE_FILE_CONTEXT_SEPARATOR: &str =
    "\n\nReferenced file contents from @file mentions:\n\n";
pub const PREAMBLE_ID_LIFETIME_MAX_COUNT: usize = 100_000;
pub const PREAMBLES_FILE_MAX_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreambleBoundaryKind {
    NewChat,
    Fork,
    Continuation,
    AgentSwitch,
    SelectionChange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum PendingPreambleBoundary {
    NewChat {
        ownership_epoch: String,
    },
    Fork {
        ownership_epoch: String,
    },
    Continuation {
        ownership_epoch: String,
    },
    AgentSwitch {
        ownership_epoch: String,
    },
    SelectionChange {
        ownership_epoch: String,
        selection_revision: u64,
    },
}

pub fn same_preamble_boundary(
    left: &PendingPreambleBoundary,
    right: &PendingPreambleBoundary,
) -> bool {
    left == right
}

pub type PreambleId = String;

static PREAMBLE_ID_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")
        .expect("preamble ID pattern")
});

pub fn is_preamble_id(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|id| PREAMBLE_ID_PATTERN.is_match(id))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct PreambleUuid(String);

impl PreambleUuid {
    pub fn into_string(self) -> String {
        self.0
    }
}

impl<'de> Deserialize<'de> for PreambleUuid {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = String::deserialize(deserializer)?;
        if PREAMBLE_ID_PATTERN.is_match(&id) {
            Ok(Self(id))
        } else {
            Err(serde::de::Error::custom(
                "expected a lowercase version 4 UUID",
            ))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "mode",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum PreambleSelectionChoice {
    Defaults,
    Explicit {
        ordered_preamble_ids: Vec<PreambleId>,
    },
}

pub fn normalize_ordered_preamble_ids(value: &Value) -> Option<Vec<PreambleId>> {
    let values = value.as_array()?;
    if values.len() > PREAMBLE_MAX_COUNT {
        return None;
    }
    let mut seen = HashSet::new();
    values
        .iter()
        .map(|value| {
            if !is_preamble_id(value) {
                return None;
            }
            let id = value.as_str()?;
            seen.insert(id).then(|| id.to_owned())
        })
        .collect()
}

pub fn split_preamble_selection(value: &str) -> Option<(&str, &str)> {
    let (id, group) = match value.split_once(':') {
        None => (value, "default"),
        Some((id, group)) if group != "default" && valid_group(group) => (id, group),
        Some(_) => return None,
    };
    PREAMBLE_ID_PATTERN.is_match(id).then_some((id, group))
}

pub(crate) fn parse_preamble_selection_ids<'a>(
    ids: impl ExactSizeIterator<Item = Option<&'a str>>,
) -> Result<Vec<PreambleId>, &'static str> {
    if ids.len() > PREAMBLE_MAX_COUNT {
        return Err("orderedPreambleIds is too long");
    }
    let mut seen = HashSet::with_capacity(ids.len());
    ids.map(|value| {
        let selection = value.ok_or("orderedPreambleIds contains an invalid preamble ID")?;
        let (id, _) = split_preamble_selection(selection)
            .ok_or("orderedPreambleIds contains an invalid preamble ID")?;
        if !seen.insert(id) {
            return Err("orderedPreambleIds contains a duplicate ID");
        }
        Ok(selection.to_owned())
    })
    .collect()
}

pub fn normalize_preamble_selection_ids(value: &Value) -> Option<Vec<PreambleId>> {
    parse_preamble_selection_ids(value.as_array()?.iter().map(Value::as_str)).ok()
}

pub fn normalize_preamble_selection_choice(value: &Value) -> Option<PreambleSelectionChoice> {
    let raw = value.as_object()?;
    match raw.get("mode")?.as_str()? {
        "defaults" if has_only_keys(raw, &["mode"]) => Some(PreambleSelectionChoice::Defaults),
        "explicit" if has_only_keys(raw, &["mode", "orderedPreambleIds"]) => {
            Some(PreambleSelectionChoice::Explicit {
                ordered_preamble_ids: normalize_preamble_selection_ids(
                    raw.get("orderedPreambleIds")?,
                )?,
            })
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPreambleSelection {
    pub revision: u64,
    pub ordered_preamble_ids: Vec<PreambleId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreambleSelectionUnavailableReason {
    Missing,
    OutOfScope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreambleSelectionReference {
    pub id: PreambleId,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnavailablePreambleSelectionReference {
    pub id: PreambleId,
    pub reason: PreambleSelectionUnavailableReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreambleSelectionProjection {
    pub catalog_revision: u64,
    pub eligible_preambles: Vec<PreambleSelectionReference>,
    pub unavailable: Vec<UnavailablePreambleSelectionReference>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreambleProjectPathRule {
    pub project_path: String,
    pub include_nested: bool,
    #[serde(default, skip_serializing_if = "OptionalNullable::is_absent")]
    pub executor_id: OptionalNullable<ExecutorId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum PreambleScope {
    Global,
    ProjectPaths { rules: Vec<PreambleProjectPathRule> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreambleTagMatchMode {
    Any,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreambleTagFilter {
    pub mode: PreambleTagMatchMode,
    pub tags: Vec<String>,
}

#[derive(Clone)]
pub struct ScriptSource(Arc<ParsedScript>);

struct ParsedScript {
    source: Box<str>,
    library: Result<Library, String>,
}

impl ScriptSource {
    pub fn library(&self) -> Result<&Library, &str> {
        self.0.library.as_ref().map_err(String::as_str)
    }

    pub fn unavailable(source: &str, reason: String) -> Self {
        Self(Arc::new(ParsedScript {
            source: source.into(),
            library: Err(reason),
        }))
    }

    pub fn stored(source: &str) -> Self {
        source
            .parse()
            .unwrap_or_else(|error| Self::unavailable(source, error))
    }
}

impl std::str::FromStr for ScriptSource {
    type Err = String;

    fn from_str(source: &str) -> Result<Self, Self::Err> {
        let library = parse_library(source)?;
        if library
            .groups
            .values()
            .any(|group| group.guidance.contains(PREAMBLE_FILE_CONTEXT_SEPARATOR))
        {
            return Err("Script guidance contains a reserved separator".into());
        }
        Ok(Self(Arc::new(ParsedScript {
            source: source.into(),
            library: Ok(library),
        })))
    }
}

impl std::ops::Deref for ScriptSource {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0.source
    }
}

impl fmt::Debug for ScriptSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.source.fmt(f)
    }
}

impl PartialEq for ScriptSource {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.source == other.0.source
    }
}

impl Eq for ScriptSource {}

impl Serialize for ScriptSource {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self)
    }
}

impl<'de> Deserialize<'de> for ScriptSource {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SourceVisitor;

        impl serde::de::Visitor<'_> for SourceVisitor {
            type Value = ScriptSource;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a script preamble source string")
            }

            fn visit_str<E: serde::de::Error>(self, source: &str) -> Result<Self::Value, E> {
                source.parse().map_err(E::custom)
            }
        }

        deserializer.deserialize_str(SourceVisitor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreambleDefinition {
    #[serde(skip)]
    pub text_error: Option<String>,
    pub enabled: bool,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet_short_name: Option<String>,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<ScriptSource>,
    pub scope: PreambleScope,
    pub agent_ids: Vec<AgentId>,
    pub tag_filter: PreambleTagFilter,
}

impl PreambleDefinition {
    pub fn unavailable(&self) -> bool {
        self.text_error.is_some() || self.script_error().is_some()
    }

    pub fn script_error(&self) -> Option<&str> {
        self.script.as_ref()?.library().err()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreambleKind {
    Text,
    Script,
    BuiltIn,
}

impl PreambleKind {
    fn is_authored(&self) -> bool {
        *self != Self::BuiltIn
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preamble {
    pub id: PreambleId,
    #[serde(skip_serializing_if = "PreambleKind::is_authored")]
    pub kind: PreambleKind,
    #[serde(flatten)]
    pub definition: PreambleDefinition,
    pub created_at: String,
    pub updated_at: String,
}

impl<'de> Deserialize<'de> for Preamble {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            id: PreambleId,
            kind: Option<PreambleKind>,
            #[serde(flatten)]
            definition: PreambleDefinition,
            created_at: String,
            updated_at: String,
        }

        let wire = Wire::deserialize(deserializer)?;
        let kind = match (wire.kind, wire.definition.script.is_some()) {
            (Some(PreambleKind::Text), false)
            | (Some(PreambleKind::Script), true)
            | (Some(PreambleKind::BuiltIn), _) => wire.kind,
            (None, false) => Some(PreambleKind::Text),
            (None, true) => Some(PreambleKind::Script),
            _ => None,
        }
        .ok_or_else(|| serde::de::Error::custom("invalid preamble kind"))?;
        Ok(Self {
            id: wire.id,
            kind,
            definition: wire.definition,
            created_at: wire.created_at,
            updated_at: wire.updated_at,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestorablePreamble {
    pub id: PreambleId,
    pub title: String,
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreamblesSnapshot {
    pub restorable_preambles: Vec<RestorablePreamble>,
    pub revision: u64,
    pub preambles: Vec<Preamble>,
}

impl Serialize for PreamblesSnapshot {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let errors: BTreeMap<_, _> = self
            .preambles
            .iter()
            .filter_map(|preamble| Some((&preamble.id, preamble.definition.script_error()?)))
            .collect();
        let text_errors: BTreeMap<_, _> = self
            .preambles
            .iter()
            .filter_map(|entry| Some((&entry.id, entry.definition.text_error.as_ref()?)))
            .collect();
        let mut snapshot = serializer.serialize_struct(
            "PreamblesSnapshot",
            2 + usize::from(!errors.is_empty())
                + usize::from(!text_errors.is_empty())
                + usize::from(!self.restorable_preambles.is_empty()),
        )?;
        snapshot.serialize_field("revision", &self.revision)?;
        snapshot.serialize_field("preambles", &self.preambles)?;
        if !errors.is_empty() {
            snapshot.serialize_field("scriptErrors", &errors)?;
        }
        if !text_errors.is_empty() {
            snapshot.serialize_field("textErrors", &text_errors)?;
        }
        if !self.restorable_preambles.is_empty() {
            snapshot.serialize_field("restorablePreambles", &self.restorable_preambles)?;
        }
        snapshot.end()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PreamblesMutationResponse {
    pub success: bool,
    pub snapshot: PreamblesSnapshot,
}

pub(crate) const PREAMBLES_INVALIDATION_REASONS: &[&str] =
    &["created", "updated", "removed", "reordered"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreamblesInvalidationReason {
    Created,
    Updated,
    Removed,
    Reordered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct PreambleErrorCode(&'static str);

impl PreambleErrorCode {
    pub const VALIDATION_FAILED: Self = Self("PREAMBLE_VALIDATION_FAILED");
    pub const DATA_CHANGED: Self = Self("PREAMBLE_DATA_CHANGED");
    pub const NOT_FOUND: Self = Self("PREAMBLE_NOT_FOUND");
    pub const REVISION_CONFLICT: Self = Self("PREAMBLE_REVISION_CONFLICT");
    pub const REVISION_EXHAUSTED: Self = Self("PREAMBLE_REVISION_EXHAUSTED");
    pub const LIMIT_REACHED: Self = Self("PREAMBLE_LIMIT_REACHED");
    pub const COMBINED_LIMIT_EXCEEDED: Self = Self("PREAMBLE_COMBINED_LIMIT_EXCEEDED");
    pub const PROJECT_PATH_OUTSIDE_BASE: Self = Self("PREAMBLE_PROJECT_PATH_OUTSIDE_BASE");
    pub const PROJECT_PATH_NOT_FOUND: Self = Self("PREAMBLE_PROJECT_PATH_NOT_FOUND");
    pub const PROJECT_PATH_INACCESSIBLE: Self = Self("PREAMBLE_PROJECT_PATH_INACCESSIBLE");
    pub const PROJECT_PATH_NOT_DIRECTORY: Self = Self("PREAMBLE_PROJECT_PATH_NOT_DIRECTORY");
    pub const ID_COLLISION: Self = Self("PREAMBLE_ID_COLLISION");
    pub const ID_LIFETIME_LIMIT_REACHED: Self = Self("PREAMBLE_ID_LIFETIME_LIMIT_REACHED");
    pub const CATALOG_SAVE_UNKNOWN: Self = Self("PREAMBLE_CATALOG_SAVE_UNKNOWN");
    pub const SNIPPET_NAME_CONFLICT: Self = Self("PREAMBLE_SNIPPET_NAME_CONFLICT");

    pub fn as_str(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for PreambleErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

pub fn render_preamble_content<S: AsRef<str>>(
    content: &str,
    values: &RuntimeTemplateValues<S>,
) -> Result<String, TemplateExpansionError> {
    expand_template(
        content,
        RUNTIME_TEMPLATE_VARIABLES,
        |variable| values.get(variable),
        PREAMBLE_COMBINED_MAX_LENGTH as f64,
    )
}

fn has_only_keys(value: &Map<String, Value>, keys: &[&str]) -> bool {
    value.keys().all(|key| keys.contains(&key.as_str()))
}

fn non_empty_string(value: &Value) -> Option<&str> {
    let content = trim(value.as_str()?);
    (!content.is_empty()).then_some(content)
}

fn timestamp(value: &Value) -> Option<String> {
    to_iso_string(date_parse(value.as_str()?)?).ok()
}

fn non_negative_safe_integer(value: &Value) -> Option<u64> {
    let number = as_number(value)?;
    (is_safe_integer(number) && number >= 0.0).then_some(number as u64)
}

pub fn is_preamble_boundary_kind(value: &Value) -> Option<PreambleBoundaryKind> {
    Some(match value.as_str()? {
        "new-chat" => PreambleBoundaryKind::NewChat,
        "fork" => PreambleBoundaryKind::Fork,
        "continuation" => PreambleBoundaryKind::Continuation,
        "agent-switch" => PreambleBoundaryKind::AgentSwitch,
        "selection-change" => PreambleBoundaryKind::SelectionChange,
        _ => return None,
    })
}

pub fn normalize_pending_preamble_boundary(value: &Value) -> Option<PendingPreambleBoundary> {
    let raw = value.as_object()?;
    let kind = is_preamble_boundary_kind(raw.get("kind")?)?;
    let ownership_epoch = non_empty_string(raw.get("ownershipEpoch")?)?.to_owned();
    if kind == PreambleBoundaryKind::SelectionChange {
        if !has_only_keys(raw, &["kind", "ownershipEpoch", "selectionRevision"]) {
            return None;
        }
        let selection_revision = non_negative_safe_integer(raw.get("selectionRevision")?)?;
        return Some(PendingPreambleBoundary::SelectionChange {
            ownership_epoch,
            selection_revision,
        });
    }
    if !has_only_keys(raw, &["kind", "ownershipEpoch"]) {
        return None;
    }
    Some(match kind {
        PreambleBoundaryKind::NewChat => PendingPreambleBoundary::NewChat { ownership_epoch },
        PreambleBoundaryKind::Fork => PendingPreambleBoundary::Fork { ownership_epoch },
        PreambleBoundaryKind::Continuation => {
            PendingPreambleBoundary::Continuation { ownership_epoch }
        }
        PreambleBoundaryKind::AgentSwitch => {
            PendingPreambleBoundary::AgentSwitch { ownership_epoch }
        }
        PreambleBoundaryKind::SelectionChange => return None,
    })
}

pub fn normalize_chat_preamble_selection(value: &Value) -> Option<ChatPreambleSelection> {
    let raw = value.as_object()?;
    if !has_only_keys(raw, &["revision", "orderedPreambleIds"]) {
        return None;
    }
    let revision = non_negative_safe_integer(raw.get("revision")?)?;
    let ordered_preamble_ids = normalize_preamble_selection_ids(raw.get("orderedPreambleIds")?)?;
    Some(ChatPreambleSelection {
        revision,
        ordered_preamble_ids,
    })
}

pub fn is_preambles_invalidation_reason(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|reason| PREAMBLES_INVALIDATION_REASONS.contains(&reason))
}

pub fn normalize_preamble_title(value: &Value) -> Option<String> {
    let title = non_empty_string(value)?;
    if title.contains(['\r', '\n']) || title.chars().count() > PREAMBLE_TITLE_MAX_CODE_POINTS {
        return None;
    }
    Some(title.to_owned())
}

pub fn normalize_preamble_scope(value: &Value) -> Option<PreambleScope> {
    let raw = value.as_object()?;
    match raw.get("type")?.as_str()? {
        "global" if has_only_keys(raw, &["type"]) => Some(PreambleScope::Global),
        "project-paths" if has_only_keys(raw, &["type", "rules"]) => {
            let rules = raw.get("rules")?.as_array()?;
            if rules.is_empty() || rules.len() > PREAMBLE_PATH_RULE_MAX_COUNT {
                return None;
            }
            let mut parsed = Vec::with_capacity(rules.len());
            let mut paths = HashSet::new();
            for rule in rules {
                let rule = rule.as_object()?;
                if !has_only_keys(rule, &["executorId", "projectPath", "includeNested"]) {
                    return None;
                }
                let executor_id =
                    parse_executor_id(rule.get("executorId").unwrap_or(&Value::Null))?;
                let project_path = rule.get("projectPath")?.as_str()?.to_owned();
                if trim(&project_path).is_empty() {
                    return None;
                }
                let include_nested = rule.get("includeNested")?.as_bool()?;
                if !paths.insert((executor_id.clone(), project_path.clone())) {
                    return None;
                }
                let executor_id = if executor_id == LOCAL_EXECUTOR_ID {
                    OptionalNullable::ABSENT
                } else {
                    OptionalNullable::some(executor_id)
                };
                parsed.push(PreambleProjectPathRule {
                    project_path,
                    include_nested,
                    executor_id,
                });
            }
            Some(PreambleScope::ProjectPaths { rules: parsed })
        }
        _ => None,
    }
}

fn normalize_preamble_agent_ids(value: Option<&Value>) -> Option<Vec<AgentId>> {
    let Some(value) = value else {
        return Some(Vec::new());
    };
    let values = value.as_array()?;
    if values.len() > PREAMBLE_AGENT_FILTER_MAX_COUNT {
        return None;
    }
    let mut seen = HashSet::new();
    values
        .iter()
        .map(|value| {
            if !is_agent_id(value) {
                return None;
            }
            let id = value.as_str()?;
            seen.insert(id).then(|| AgentId::new(id))
        })
        .collect()
}

fn normalize_preamble_tag_filter(value: Option<&Value>) -> Option<PreambleTagFilter> {
    let Some(value) = value else {
        return Some(PreambleTagFilter {
            mode: PreambleTagMatchMode::Any,
            tags: Vec::new(),
        });
    };
    let raw = value.as_object()?;
    if !has_only_keys(raw, &["mode", "tags"]) {
        return None;
    }
    let mode = match raw.get("mode")?.as_str()? {
        "any" => PreambleTagMatchMode::Any,
        "all" => PreambleTagMatchMode::All,
        _ => return None,
    };
    let values = raw.get("tags")?.as_array()?;
    if values.len() > PREAMBLE_TAG_FILTER_MAX_COUNT {
        return None;
    }
    let mut seen = HashSet::new();
    let mut tags = Vec::with_capacity(values.len());
    for value in values {
        let text = value.as_str()?;
        let tag = normalize_tag_slug(text);
        if tag.is_empty()
            || tag != text
            || tag.chars().count() > PREAMBLE_TAG_MAX_CODE_POINTS
            || !seen.insert(text)
        {
            return None;
        }
        tags.push(tag);
    }
    Some(PreambleTagFilter { mode, tags })
}

const PREAMBLE_DEFINITION_KEYS: &[&str] = &[
    "enabled",
    "title",
    "snippetShortName",
    "content",
    "script",
    "scope",
    "agentIds",
    "tagFilter",
];

pub fn normalize_preamble_definition_input(value: &Value) -> Option<PreambleDefinition> {
    let raw = value.as_object()?;
    if !has_only_keys(raw, PREAMBLE_DEFINITION_KEYS) {
        return None;
    }
    normalize_preamble_definition(raw, raw.get("content")?.as_str()?, false, authored_script)
}

fn authored_script(source: &str) -> Option<ScriptSource> {
    source.parse().ok()
}

fn stored_script(source: &str) -> Option<ScriptSource> {
    (!trim(source).is_empty()).then(|| ScriptSource::stored(source))
}

fn normalize_preamble_definition(
    raw: &Map<String, Value>,
    content: &str,
    allow_empty: bool,
    parse_script: impl FnOnce(&str) -> Option<ScriptSource>,
) -> Option<PreambleDefinition> {
    let title = normalize_preamble_title(raw.get("title")?)?;
    let snippet_short_name = match raw.get("snippetShortName") {
        None => None,
        Some(value) if is_snippet_short_name(value) => Some(value.as_str()?.to_owned()),
        Some(_) => return None,
    };
    let scope = normalize_preamble_scope(raw.get("scope")?)?;
    let agent_ids = normalize_preamble_agent_ids(raw.get("agentIds"))?;
    let tag_filter = normalize_preamble_tag_filter(raw.get("tagFilter"))?;
    let enabled = raw.get("enabled")?.as_bool()?;
    let script = match raw.get("script") {
        Some(value) => {
            if !content.is_empty() || snippet_short_name.is_some() {
                return None;
            }
            Some(parse_script(value.as_str()?)?)
        }
        None => {
            if (trim(content).is_empty() && !(allow_empty && content.is_empty()))
                || utf16::len(content) > PREAMBLE_CONTENT_MAX_LENGTH
                || content.contains(PREAMBLE_FILE_CONTEXT_SEPARATOR)
            {
                return None;
            }
            None
        }
    };
    Some(PreambleDefinition {
        text_error: None,
        enabled,
        title,
        snippet_short_name,
        content: content.to_owned(),
        script,
        scope,
        agent_ids,
        tag_filter,
    })
}

pub fn normalize_preamble(value: &Value) -> Option<Preamble> {
    preamble(value, Body::Required, authored_script)
}

pub fn normalize_stored_preamble(value: &Value) -> Option<Preamble> {
    preamble(value, Body::Required, stored_script)
}

pub fn normalize_preamble_metadata(value: &Value) -> Option<Preamble> {
    preamble(value, Body::Metadata, |_| None)
}

enum Body {
    Required,
    Metadata,
    Unavailable,
}

fn preamble(
    value: &Value,
    body: Body,
    parse_script: impl FnOnce(&str) -> Option<ScriptSource>,
) -> Option<Preamble> {
    let raw = value.as_object()?;
    if raw.keys().any(|key| {
        !(matches!(key.as_str(), "id" | "kind" | "createdAt" | "updatedAt")
            || PREAMBLE_DEFINITION_KEYS.contains(&key.as_str()))
    }) {
        return None;
    }
    let id = strict_json::decode::<PreambleUuid>(raw.get("id")?)
        .ok()?
        .into_string();
    let content = match body {
        Body::Metadata => "",
        _ => raw.get("content")?.as_str()?,
    };
    let kind = match raw.get("kind").and_then(Value::as_str) {
        None if raw.get("script").is_some() => PreambleKind::Script,
        None => PreambleKind::Text,
        Some("text") if raw.get("script").is_none() => PreambleKind::Text,
        Some("script") if raw.get("script").is_some() => PreambleKind::Script,
        Some("built-in") => PreambleKind::BuiltIn,
        _ => return None,
    };
    let definition = normalize_preamble_definition(
        raw,
        content,
        !matches!(body, Body::Required) || kind == PreambleKind::BuiltIn,
        parse_script,
    )?;
    let created_at = timestamp(raw.get("createdAt")?)?;
    let updated_at = timestamp(raw.get("updatedAt")?)?;
    Some(Preamble {
        id,
        kind,
        definition,
        created_at,
        updated_at,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreambleCatalog {
    revision: JsSafeU64,
    #[serde(rename = "preambles")]
    _preambles: serde::de::IgnoredAny,
    #[serde(default, rename = "scriptErrors")]
    script_errors: BTreeMap<String, String>,
    #[serde(default, rename = "textErrors")]
    text_errors: BTreeMap<String, String>,
    #[serde(default, rename = "restorablePreambles")]
    restorable_preambles: Vec<RestorablePreamble>,
}

pub fn normalize_preambles_snapshot(value: &Value) -> Option<PreamblesSnapshot> {
    let catalog: PreambleCatalog = strict_json::decode(value).ok()?;
    let items = value["preambles"].as_array()?;
    if items.len() > PREAMBLE_MAX_COUNT {
        return None;
    }
    let mut preambles = Vec::with_capacity(items.len());
    let mut ids = HashSet::new();
    let mut snippet_names = HashSet::new();
    for item in items {
        let id = item["id"].as_str()?;
        let text_error = catalog.text_errors.get(id);
        let script_error = catalog.script_errors.get(id);
        if text_error.is_some_and(|e| e.trim().is_empty() || item.get("script").is_some())
            || script_error.is_some_and(|e| e.trim().is_empty() || item.get("script").is_none())
        {
            return None;
        }
        let mut preamble = preamble(
            item,
            if text_error.is_some() {
                Body::Unavailable
            } else {
                Body::Required
            },
            |source| match script_error {
                Some(reason) => Some(ScriptSource::unavailable(source, reason.clone())),
                None => stored_script(source),
            },
        )?;
        preamble.definition.text_error = text_error.cloned();
        if !ids.insert(preamble.id.clone())
            || preamble
                .definition
                .snippet_short_name
                .as_ref()
                .is_some_and(|name| !snippet_names.insert(name.clone()))
        {
            return None;
        }
        preambles.push(preamble);
    }
    if !catalog.text_errors.keys().all(|id| ids.contains(id)) {
        return None;
    }
    let mut restorable = HashSet::new();
    if !catalog.restorable_preambles.iter().all(|entry| {
        is_preamble_id(&Value::String(entry.id.clone()))
            && !trim(&entry.title).is_empty()
            && restorable.insert(&entry.id)
    }) {
        return None;
    }
    Some(PreamblesSnapshot {
        restorable_preambles: catalog.restorable_preambles,
        revision: catalog.revision.get(),
        preambles,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selection_groups_survive_storage_but_do_not_create_catalog_ids() {
        let id = "11111111-1111-4111-8111-111111111111";
        let member = format!("{id}:member_2");
        assert_eq!(split_preamble_selection(id), Some((id, "default")));
        assert_eq!(split_preamble_selection(&member), Some((id, "member_2")));
        let stored = json!({"revision":1,"orderedPreambleIds":[member]});
        assert_eq!(
            json!(normalize_chat_preamble_selection(&stored).unwrap()),
            stored
        );
        assert!(normalize_ordered_preamble_ids(&json!([member])).is_none());
        assert!(normalize_preamble_selection_ids(&json!([id, member])).is_none());
        assert!(
            normalize_preamble_selection_ids(&json!([member, format!("{id}:other")])).is_none()
        );
        for group in ["", "default", "Member", "a:b", "0", "a-b", &"a".repeat(65)] {
            assert!(split_preamble_selection(&format!("{id}:{group}")).is_none());
        }
    }

    #[test]
    fn script_catalog_requires_only_authored_source() {
        let source =
            r#"preamble(name="Example", groups={"default": {"guidance": "Hello", "exports": []}})"#;
        let input = json!({"enabled":false,"title":"Example","content":"","script":source,"scope":{"type":"global"}});
        let definition = normalize_preamble_definition_input(&input).unwrap();
        assert_eq!(definition.script.as_deref(), Some(source));
        let cloned = definition.clone();
        let original = definition.script.as_ref().unwrap();
        assert!(std::ptr::eq(
            original.library().unwrap(),
            cloned.script.as_ref().unwrap().library().unwrap()
        ));
        let restored: PreambleDefinition = serde_json::from_value(json!(definition)).unwrap();
        assert_eq!(definition, restored);
        assert!(!std::ptr::eq(
            original.library().unwrap(),
            restored.script.as_ref().unwrap().library().unwrap()
        ));
        assert!(serde_json::from_value::<ScriptSource>(json!("run_action()")).is_err());
        let mut stored = input.clone();
        stored["id"] = json!("11111111-1111-4111-8111-111111111111");
        stored["createdAt"] = json!("2026-01-01T00:00:00.000Z");
        stored["updatedAt"] = stored["createdAt"].clone();
        assert_eq!(normalize_preamble(&stored).unwrap().definition, definition);
        for (key, value) in [
            ("content", json!(" ")),
            ("content", json!("@file")),
            ("snippetShortName", json!("example")),
            ("script", Value::Null),
            ("script", json!("print(1)")),
            (
                "script",
                json!(format!(
                    "{source}{}",
                    " ".repeat(crate::script_library::MAX_LIBRARY_BYTES)
                )),
            ),
        ] {
            let mut bad = input.clone();
            bad[key] = value.clone();
            assert!(normalize_preamble_definition_input(&bad).is_none());
            let mut bad = stored.clone();
            bad[key] = value;
            assert!(normalize_preamble(&bad).is_none());
        }
    }

    #[test]
    fn a_stored_script_that_no_longer_parses_is_kept_with_its_error() {
        let source = "preamble(name='Old', groups={'default': {'guidance': 'Hello', 'exports': [report]}})\ndef report(chat):\n    return removed_call(chat)\n";
        let at = "2026-01-01T00:00:00.000Z";
        let id = "11111111-1111-4111-8111-111111111111";
        let stored = json!({"id":id,"createdAt":at,"updatedAt":at,"enabled":true,"title":"Old",
            "content":"","script":source,"scope":{"type":"global"}});
        assert!(normalize_preamble(&stored).is_none());
        let preamble = normalize_stored_preamble(&stored).unwrap();
        assert_eq!(preamble.definition.script.as_deref(), Some(source));
        let error = preamble.definition.script_error().unwrap().to_owned();
        assert!(error.contains("removed_call"), "{error}");

        let snapshot = PreamblesSnapshot {
            restorable_preambles: Default::default(),
            revision: 3,
            preambles: vec![preamble],
        };
        let wire = json!(snapshot);
        assert_eq!(wire["scriptErrors"], json!({ id: error }));
        assert_eq!(wire["preambles"][0]["script"], source);
        assert_eq!(normalize_preambles_snapshot(&wire), Some(snapshot));

        for blank in ["", " \n"] {
            let mut empty = stored.clone();
            empty["script"] = json!(blank);
            assert!(normalize_stored_preamble(&empty).is_none());
        }
    }

    #[test]
    fn built_in_snapshots_accept_shipped_text_and_script_with_restore_candidates() {
        let at = "2026-01-01T00:00:00.000Z";
        let first = "11111111-1111-4111-8111-111111111111";
        let second = "22222222-2222-4222-8222-222222222222";
        let source = "preamble(name='Example', groups={'default': {'guidance': 'Hello'}})";
        let catalog = json!({"revision":2,"preambles":[
            {"id":first,"kind":"built-in","enabled":false,"title":"Text","content":"Shipped text","scope":{"type":"global"},"createdAt":at,"updatedAt":at},
            {"id":second,"kind":"built-in","enabled":false,"title":"Script","content":"","script":source,"scope":{"type":"global"},"createdAt":at,"updatedAt":at}
        ],"restorablePreambles":[{"id":first,"title":"Text","deleted":true}]});
        let snapshot = normalize_preambles_snapshot(&catalog).unwrap();
        assert_eq!(snapshot.preambles[0].kind, PreambleKind::BuiltIn);
        assert_eq!(snapshot.preambles[0].definition.content, "Shipped text");
        assert_eq!(snapshot.preambles[1].kind, PreambleKind::BuiltIn);
        assert_eq!(snapshot.preambles[1].definition.script.as_deref(), Some(source));
        assert_eq!(snapshot.restorable_preambles[0].id, first);
        let mut duplicate = catalog.clone();
        duplicate["restorablePreambles"] = json!([
            {"id":first,"title":"Text","deleted":true},
            {"id":first,"title":"Text","deleted":false}
        ]);
        assert!(normalize_preambles_snapshot(&duplicate).is_none());
    }

    #[test]
    fn catalog_requires_a_closed_header_and_unique_preamble_ids() {
        let at = "2026-01-01T00:00:00.000Z";
        let item = json!({"id":"11111111-1111-4111-8111-111111111111", "createdAt":at, "updatedAt":at,
            "enabled":true,"title":" Synthetic ","content":"Synthetic text","scope":{"type":"global"}});
        let mut catalog = json!({"revision":2.0,"preambles":[item]});
        let snapshot = normalize_preambles_snapshot(&catalog).unwrap();
        assert_eq!(snapshot.revision, 2);
        assert_eq!(snapshot.preambles[0].definition.title, "Synthetic");
        catalog["textErrors"] = json!({(snapshot.preambles[0].id.clone()): "Combined limit"});
        let decoded = normalize_preambles_snapshot(&catalog).unwrap();
        assert!(decoded.preambles[0].definition.unavailable());
        assert_eq!(decoded.preambles[0].definition.content, "Synthetic text");
        for (key, value) in [
            ("revision", json!(2.5)),
            ("extra", Value::Null),
            ("preambles", json!([item, item])),
        ] {
            let mut bad = catalog.clone();
            bad[key] = value;
            assert!(normalize_preambles_snapshot(&bad).is_none(), "{key}");
        }
        catalog["preambles"][0]["id"] = json!("invalid");
        assert!(normalize_preambles_snapshot(&catalog).is_none());
    }

    #[test]
    fn preamble_uuids_read_lowercase_v4_uuids_and_round_trip() {
        let id = "11111111-1111-4111-8111-111111111111";
        let read: PreambleUuid = serde_json::from_value(json!(id)).unwrap();
        let written = serde_json::to_value(&read).unwrap();
        assert_eq!(written, json!(id));
        assert_eq!(
            serde_json::from_value::<PreambleUuid>(written).unwrap(),
            read
        );
        assert_eq!(read.into_string(), id);
        for value in [
            json!("AAAAAAAA-1111-4111-8111-111111111111"),
            json!("11111111-1111-1111-8111-111111111111"),
            json!(2),
        ] {
            assert!(
                serde_json::from_value::<PreambleUuid>(value.clone()).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn normalizes_omitted_and_explicit_automatic_filters_without_broadening_malformed_values() {
        let mut definition = json!({"enabled":true,"title":"  Synthetic  ","content":"Keep  spaces","scope":{"type":"global"}});
        let result = normalize_preamble_definition_input(&definition).unwrap();
        assert_eq!(result.title, "Synthetic");
        assert_eq!(result.content, "Keep  spaces");
        assert!(json!(result).get("script").is_none());
        assert!(result.agent_ids.is_empty());
        assert!(result.tag_filter.tags.is_empty());
        definition["agentIds"] = Value::Null;
        assert!(normalize_preamble_definition_input(&definition).is_none());
        definition["agentIds"] = json!(["codex"]);
        definition["tagFilter"] = json!({"mode":"all","tags":["Backend"]});
        assert!(normalize_preamble_definition_input(&definition).is_none());
    }

    #[test]
    fn applies_title_limits_in_code_points_and_body_limits_in_utf16() {
        let emoji = "\u{1f600}";
        assert!(
            normalize_preamble_title(&json!(emoji.repeat(PREAMBLE_TITLE_MAX_CODE_POINTS)))
                .is_some()
        );
        assert!(
            normalize_preamble_title(&json!(emoji.repeat(PREAMBLE_TITLE_MAX_CODE_POINTS + 1)))
                .is_none()
        );
        let mut definition = json!({"enabled":true,"title":"Synthetic","content":emoji.repeat(PREAMBLE_CONTENT_MAX_LENGTH / 2),"scope":{"type":"global"}});
        assert!(normalize_preamble_definition_input(&definition).is_some());
        definition["content"] = json!(emoji.repeat(PREAMBLE_CONTENT_MAX_LENGTH / 2 + 1));
        assert!(normalize_preamble_definition_input(&definition).is_none());
    }
}
