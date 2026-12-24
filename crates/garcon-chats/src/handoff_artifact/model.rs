use garcon_contract::chat_handoff_artifact_contracts::ChatHandoffArtifactExcludedEntryCount;
use serde::{Deserialize, Serialize, Serializer, ser::SerializeMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EntryTag {
    User,
    Assistant,
    AssistantProgress,
    CommandOutput,
    CommandResult,
    Compaction,
    ToolCall,
    Handoff,
    Notice,
}

impl EntryTag {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::AssistantProgress => "assistant-progress",
            Self::CommandOutput => "command-output",
            Self::CommandResult => "command-result",
            Self::Compaction => "compaction",
            Self::ToolCall => "tool-call",
            Self::Handoff => "handoff",
            Self::Notice => "notice",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attribute {
    pub name: String,
    pub value: String,
}

impl Attribute {
    pub(super) fn new(name: &str, value: &str) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceEntry {
    pub ordinal: u64,
    pub turn: usize,
    pub level: usize,
    pub tag: EntryTag,
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix_before_literal: Option<String>,
    pub abridged: bool,
    pub attributes: Vec<Attribute>,
}

impl Serialize for SourceEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("ordinal", &self.ordinal)?;
        map.serialize_entry("turn", &self.turn)?;
        map.serialize_entry("level", &self.level)?;
        map.serialize_entry("tag", &self.tag)?;
        if self.tag != EntryTag::Assistant {
            map.serialize_entry("attributes", &self.attributes)?;
        }
        map.serialize_entry("body", &self.body)?;
        if let Some(prefix) = &self.prefix_before_literal {
            map.serialize_entry("prefixBeforeLiteral", prefix)?;
        }
        map.serialize_entry("abridged", &self.abridged)?;
        if self.tag == EntryTag::Assistant {
            map.serialize_entry("attributes", &self.attributes)?;
        }
        map.end()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceFold {
    pub entries: Vec<SourceEntry>,
    pub has_publication_gap: bool,
    pub source_entry_count: u64,
    pub eligible_entry_count: u64,
    pub excluded_entry_counts: Vec<ChatHandoffArtifactExcludedEntryCount>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gap {
    pub after_ordinal: Option<u64>,
    pub before_ordinal: Option<u64>,
    pub omitted_eligible_entry_count: u64,
}

#[derive(Debug, Serialize)]
pub struct RenderedEntry<'a> {
    pub source: &'a SourceEntry,
    pub xml: String,
    pub abridged: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Node<'a> {
    Entry { entry: RenderedEntry<'a> },
    Gap { gap: Gap },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Selection<'a> {
    pub nodes: Vec<Node<'a>>,
    pub admission_cost: garcon_js::Number,
    pub included_entry_count: u64,
    pub budget_omitted_entry_count: u64,
    pub abridged_entry_count: u64,
    pub gap_count: u64,
    pub projection_truncated: bool,
}
