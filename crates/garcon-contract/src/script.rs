use std::io::{self, Write};

use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

mod call_validation;
mod delegation;
mod discovery;
mod exports;
mod forks;
mod functions;
mod metadata;
mod operations;
pub mod preamble;
mod rows;
mod schedules;
mod value;
mod workflow;
pub(crate) use delegation::MAX_TURNS;
pub use delegation::*;
pub use discovery::*;
pub use exports::*;
pub use forks::*;
pub use functions::ScriptFunction;
pub use metadata::*;
pub use operations::*;
pub use rows::*;
pub use schedules::*;
pub(crate) use value::NullableValue;
pub use value::{
    ScriptObject, ScriptValue, object_depth_is_valid, object_is_valid, returned_value,
};
pub use workflow::*;

pub fn valid_data_key(key: &str) -> bool {
    (1..=128).contains(&key.len()) && !key.chars().any(char::is_control)
}

pub const SCRIPT_VERSION: u32 = 2;
pub const SCRIPT_MAX_CALLS: usize = 64;
pub const SCRIPT_MAX_SOURCE_BYTES: usize = 64 << 10;
pub const SCRIPT_MAX_VALUE_BYTES: usize = 64 << 10;
pub const SCRIPT_MAX_PREFIX_BYTES: usize = 1 << 20;
pub const SCRIPT_MAX_EMITTED_BYTES: usize = 256 << 10;
pub const PREAMBLE_DATA_MAX_BYTES: usize = 128 << 10;
pub const SCRIPT_MAX_STEP_BYTES: usize = PREAMBLE_DATA_MAX_BYTES
    + 2 * crate::script_library::MAX_SELECTED_BYTES
    + 2 * SCRIPT_MAX_SOURCE_BYTES
    + SCRIPT_MAX_PREFIX_BYTES
    + 2 * SCRIPT_MAX_VALUE_BYTES;
pub const SCRIPT_MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScriptStepRequest {
    pub version: u32,
    pub source: String,
    pub profile: ScriptProfile,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub libraries: Vec<crate::script_library::ScriptLibrary>,
    pub answers: Vec<ScriptAnswer>,
}

impl ScriptStepRequest {
    pub fn accepts(&self, reply: &ScriptStepReply) -> bool {
        use crate::garcon_workflow_signal::{
            WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES, WORKFLOW_SIGNALS_PER_MESSAGE_MAX, is_item_key,
            is_signal_name,
        };
        match (&self.profile, reply) {
            (
                _,
                ScriptStepReply::Failed {
                    library_id,
                    line,
                    message,
                    detail,
                    ..
                },
            ) => {
                self.accepts_diagnostic_location(library_id.as_deref(), *line)
                    && !message.is_empty()
                    && message.len() <= crate::script_result::MAX_SCRIPT_DIAGNOSTIC_BYTES
                    && detail.as_ref().is_none_or(ScriptFailureDetail::is_valid)
            }
            (
                ScriptProfile::Interactive {
                    chat_data: initial, ..
                },
                ScriptStepReply::Need {
                    index,
                    call,
                    chat_data,
                },
            ) => {
                (initial.is_some() && call.changes_state()) == chat_data.is_some()
                    && chat_data.as_ref().is_none_or(object_is_valid)
                    && self.answers.len() < SCRIPT_MAX_CALLS
                    && *index as usize == self.answers.len()
                    && call.is_valid()
            }
            (
                ScriptProfile::Interactive {
                    chat_data: initial, ..
                },
                ScriptStepReply::Done { result, chat_data },
            ) => {
                initial.is_some() == chat_data.is_some()
                    && chat_data.as_ref().is_none_or(object_is_valid)
                    && match result {
                        ScriptReturn::Value(value) => {
                            !matches!(value, ScriptValue::Null)
                                && value.depth_is_valid(0)
                                && script_fits_encoded(result, SCRIPT_MAX_VALUE_BYTES)
                        }
                        ScriptReturn::Silent | ScriptReturn::Null => true,
                    }
            }
            (ScriptProfile::EmitOnly, ScriptStepReply::Emitted { items }) => {
                items.len() <= WORKFLOW_SIGNALS_PER_MESSAGE_MAX
                    && script_fits_encoded(items, SCRIPT_MAX_EMITTED_BYTES)
                    && items.iter().all(|item| {
                        is_signal_name(&item.name)
                            && is_item_key(&item.key)
                            && object_depth_is_valid(&item.data)
                            && script_fits_encoded(&item.data, WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES)
                    })
            }
            _ => false,
        }
    }

    const ENCODED_LIMIT: (ScriptErrorCode, &'static str) = (
        ScriptErrorCode::InvalidArgument,
        "Script request exceeds the encoded size limit.",
    );

    pub fn validate(&self) -> Result<(), (ScriptErrorCode, &'static str)> {
        self.validate_fields()?;
        if !script_fits_encoded(self, SCRIPT_MAX_STEP_BYTES) {
            return Err(Self::ENCODED_LIMIT);
        }
        Ok(())
    }

    pub fn accepts_diagnostic_location(&self, library_id: Option<&str>, line: Option<u32>) -> bool {
        let Some(line) = line else {
            return library_id.is_none();
        };
        let source = match library_id {
            None if self.source.len() <= SCRIPT_MAX_SOURCE_BYTES => &self.source,
            Some(id)
                if matches!(self.profile, ScriptProfile::Interactive { .. })
                    && self.libraries.len() <= crate::preambles::PREAMBLE_MAX_COUNT
                    && crate::script_library::valid_library_id(id) =>
            {
                let mut selected = self.libraries.iter().filter(|lib| lib.id == id);
                let Some(lib) = selected.next() else {
                    return false;
                };
                if selected.next().is_some()
                    || lib.source.len() > crate::script_library::MAX_LIBRARY_BYTES
                {
                    return false;
                }
                &lib.source
            }
            _ => return false,
        };
        line > 0 && line as usize <= 1 + source.bytes().filter(|byte| *byte == b'\n').count()
    }

    pub fn validate_fields(&self) -> Result<(), (ScriptErrorCode, &'static str)> {
        if self.version != SCRIPT_VERSION {
            return Err((
                ScriptErrorCode::UnsupportedVersion,
                "Unknown script semantics version.",
            ));
        }
        if self.source.len() > SCRIPT_MAX_SOURCE_BYTES || self.answers.len() > SCRIPT_MAX_CALLS {
            return Err((
                ScriptErrorCode::InvalidArgument,
                "Script source or answer count exceeds the limit.",
            ));
        }
        if !self.libraries.is_empty()
            && (self.profile == ScriptProfile::EmitOnly
                || self.libraries.len() > crate::preambles::PREAMBLE_MAX_COUNT
                || self
                    .libraries
                    .iter()
                    .map(|entry| entry.source.len())
                    .sum::<usize>()
                    > crate::script_library::MAX_SELECTED_BYTES)
        {
            return Err((
                ScriptErrorCode::InvalidArgument,
                "Invalid script snippet selection.",
            ));
        }
        match &self.profile {
            ScriptProfile::Interactive { chat_data, args } => {
                for object in chat_data.iter().chain(args) {
                    if !object_is_valid(object) {
                        return Err((
                            ScriptErrorCode::InvalidArgument,
                            "Script state or arguments exceed the data limits.",
                        ));
                    }
                }
            }
            ScriptProfile::EmitOnly if !self.answers.is_empty() => {
                return Err((
                    ScriptErrorCode::InvalidArgument,
                    "Emit-only scripts cannot replay host answers.",
                ));
            }
            ScriptProfile::EmitOnly => {}
        }
        for (index, answer) in self.answers.iter().enumerate() {
            if usize::try_from(answer.index).ok() != Some(index)
                || answer.call_digest.len() != 64
                || !answer
                    .call_digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err((
                    ScriptErrorCode::HistoryMismatch,
                    "Script answer prefix has an invalid index or digest.",
                ));
            }
            if !script_fits_encoded(&answer.outcome, SCRIPT_MAX_VALUE_BYTES) {
                return Err((
                    ScriptErrorCode::InvalidArgument,
                    "Script answer exceeds the size limit.",
                ));
            }
        }
        if !script_fits_encoded(&self.answers, SCRIPT_MAX_PREFIX_BYTES) {
            return Err(Self::ENCODED_LIMIT);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ScriptProfile {
    Interactive {
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        chat_data: Option<ScriptObject>,
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        args: Option<ScriptObject>,
    },
    #[serde(deserialize_with = "empty_variant")]
    EmitOnly,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyVariant {}

fn empty_variant<'de, D: Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    let EmptyVariant {} = EmptyVariant::deserialize(deserializer)?;
    Ok(())
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ScriptStepReply {
    Need {
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        chat_data: Option<ScriptObject>,
        index: u32,
        call: ScriptCall,
    },
    Done {
        result: ScriptReturn,
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        chat_data: Option<ScriptObject>,
    },
    Emitted {
        items: Vec<ScriptSignal>,
    },
    Failed {
        code: ScriptErrorCode,
        #[serde(
            rename = "libraryId",
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        library_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<ScriptFailureDetail>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, tag = "kind")]
pub enum ScriptFailureDetail {
    ScriptFailed {
        message: String,
    },
    UnavailablePreambleData,
    MissingPreambleKey {
        key: String,
    },
    ValueType {
        name: String,
        key: bool,
    },
    CallValueType {
        function: String,
        name: String,
        key: bool,
    },
    StringConversion {
        name: String,
    },
    NumberOperand {
        name: String,
    },
    NonFiniteNumber,
    IntegerRange,
    CallLimit,
    Arguments {
        function: String,
    },
    Syntax {
        construct: ScriptSyntaxConstruct,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScriptSyntaxConstruct {
    Statement,
    Call,
    CallBeforeDefinition,
    Name,
    Attribute,
    FString,
    Generator,
    Lambda,
    Await,
    Format,
    AugmentedAssign,
    Expansion,
    Annotation,
    Decorator,
    Function,
    Parameter,
    Assign,
    Depth,
    Set,
    Expression,
}

impl ScriptFailureDetail {
    pub fn is_valid(&self) -> bool {
        let word = |name: &str| {
            !name.is_empty()
                && name.len() <= 64
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        };
        let path = |name: &str| {
            !name.is_empty()
                && name.len() <= 64
                && name.split('.').all(|part| {
                    part.as_bytes()
                        .first()
                        .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
                        && part
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                })
        };
        match self {
            Self::ScriptFailed { message } => {
                !message.trim().is_empty()
                    && message.len() <= crate::script_result::MAX_SCRIPT_DIAGNOSTIC_BYTES
            }
            Self::MissingPreambleKey { key } => valid_data_key(key),
            Self::ValueType { name, .. }
            | Self::StringConversion { name }
            | Self::NumberOperand { name } => word(name),
            Self::CallValueType { function, name, .. } => {
                ScriptFunction::from_qualified_name(function).is_some() && word(name)
            }
            Self::UnavailablePreambleData
            | Self::NonFiniteNumber
            | Self::IntegerRange
            | Self::CallLimit => true,
            Self::Arguments { function } => {
                function == "fail" || ScriptFunction::from_qualified_name(function).is_some()
            }
            Self::Syntax { name, .. } => name.as_deref().is_none_or(path),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "camelCase",
    from = "ScriptReturnInput"
)]
pub enum ScriptReturn {
    Silent,
    Null,
    Value(ScriptValue),
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum ScriptReturnInput {
    Silent {},
    Null {},
    Value {
        #[serde(deserialize_with = "value::returned_value")]
        value: ScriptValue,
    },
}

impl From<ScriptReturnInput> for ScriptReturn {
    fn from(input: ScriptReturnInput) -> Self {
        match input {
            ScriptReturnInput::Silent {} => Self::Silent,
            ScriptReturnInput::Null {} => Self::Null,
            ScriptReturnInput::Value { value } => Self::Value(value),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScriptSignal {
    pub name: String,
    pub key: String,
    pub data: ScriptObject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ScriptErrorCode {
    InvalidArgument,
    UnsupportedVersion,
    HistoryMismatch,
    Syntax,
    Runtime,
    HostRefused,
    HostUnknown,
    InvalidResult,
    ResultTooLarge,
    InvalidChatData,
    MemoryLimit,
    DepthLimit,
    DeadlineExceeded,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScriptCall {
    SetPreambleData {
        id: String,
        key: String,
        value: ScriptValue,
    },
    DeletePreambleData {
        id: String,
        key: String,
    },
    #[serde(deserialize_with = "empty_variant")]
    ChatId,
    StartChat(Box<ScriptStartChat>),
    StartChildChat(Box<ScriptStartChat>),
    ResumeChat(ScriptResumeChat),
    ResumeChildChat(ScriptResumeChat),
    ReplyParent(ScriptReplyParent),
    WatchChildTurns(ScriptWatchTurns),
    GetChildTurn(ScriptGetTurn),
    WatchTurns(ScriptWatchTurns),
    GetTurn(ScriptGetTurn),
    ArchiveChildChat(ScriptChildTarget),
    StopChat(ScriptChildTarget),
    StopChildChat(ScriptChildTarget),
    DeleteChildChat(ScriptChildTarget),
    SendMessage(ScriptSendMessage),
    ListSavedWorkflows {
        limit: u32,
        offset: u64,
    },
    GetSavedWorkflow(ScriptGetSavedWorkflow),
    CreateSavedWorkflow(ScriptCreateSavedWorkflow),
    UpdateSavedWorkflow(ScriptUpdateSavedWorkflow),
    DeleteSavedWorkflow(ScriptDeleteSavedWorkflow),
    StartChildWorkflow(Box<ScriptStartWorkflow>),
    ListChildWorkflows {
        limit: u32,
        offset: u64,
    },
    GetChildWorkflow {
        run_id: crate::chat_id::ChatId,
        offset: u32,
        limit_bytes: u32,
    },
    AnswerChildWorkflow {
        run_id: crate::chat_id::ChatId,
        question_id: String,
        choice: String,
        fields: ScriptObject,
    },
    RetryChildWorkflow {
        run_id: crate::chat_id::ChatId,
        step_id: String,
        attempt: u32,
    },
    StopChildWorkflow {
        run_id: crate::chat_id::ChatId,
    },
    ListChildChats {
        limit: u32,
        offset: u64,
    },
    ListChats(crate::workspace_reads::ListChatsRequest),
    SearchTranscripts(
        #[serde(deserialize_with = "search_transcripts")]
        crate::workspace_reads::SearchTranscriptsRequest,
    ),
    ReadChat(#[serde(deserialize_with = "read_chat")] crate::workspace_reads::ReadChatRequest),
    AddRow(ScriptAddRow),
    AddChatRow(ScriptAddChatRow),
    ChatStatus(ScriptChatStatus),
    ListAgents(ScriptListAgents),
    ListModels(ScriptListModels),
    GetSnippet {
        #[serde(rename = "ref")]
        reference: String,
    },
    CheckScript {
        source: String,
    },
    CreateTextSnippet {
        title: String,
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        default_arguments: Option<String>,
    },
    CreateScriptSnippet {
        source: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
    UpdateSnippet {
        #[serde(rename = "ref")]
        reference: String,
        content: String,
        expected_revision: String,
    },
    ListPreambles(ScriptListPreambles),
    RenameChat(ScriptRenameChat),
    ArchiveChat(ScriptArchiveChat),
    UnarchiveChat(ScriptUnarchiveChat),
    PinChat(ScriptPinChat),
    UnpinChat(ScriptUnpinChat),
    SetChatTags(ScriptSetChatTags),
    ListSchedules(ScriptListSchedules),
    GetSchedule(ScriptGetSchedule),
    ScheduleHistory(ScriptScheduleHistory),
    CreateSchedule(ScriptCreateSchedule),
    UpdateSchedule(ScriptUpdateSchedule),
    EnableSchedule(ScriptEnableSchedule),
    DisableSchedule(ScriptDisableSchedule),
    DeleteSchedule(ScriptDeleteSchedule),
    ExportChat(ScriptExportChat),
    ExportHandoff(ScriptExportHandoff),
    ForkChat(ScriptForkChat),
    AnswerPermission(ScriptAnswerPermission),
    AnswerQuestion(ScriptAnswerQuestion),
    TicketWrite {
        #[serde(rename = "idempotency_key", skip_serializing_if = "Option::is_none")]
        idempotency_key: Option<String>,
        #[serde(deserialize_with = "ticket_mutation")]
        payload: crate::ticket_commands::MarkupTicketMutationPayload,
    },
    TicketRead {
        payload: crate::ticket_commands::TicketReadPayload,
    },
}

fn ticket_mutation<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<crate::ticket_commands::MarkupTicketMutationPayload, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    crate::ticket_commands::parse_markup_ticket_mutation_payload(&value)
        .map_err(serde::de::Error::custom)
}

pub fn accepts_script_search(input: &crate::workspace_reads::SearchTranscriptsRequest) -> bool {
    use crate::chat_search::{
        CHAT_SEARCH_MAX_OFFSET, CHAT_SEARCH_MAX_PAGE_SIZE, CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT,
    };
    input.query.len() <= 16 << 10
        && input.query.encode_utf16().count() <= 4096
        && !garcon_js::trim(&input.query).is_empty()
        && input
            .filter
            .as_ref()
            .is_none_or(|filter| filter.len() <= 4096)
        && input.offset <= CHAT_SEARCH_MAX_OFFSET
        && (1..=CHAT_SEARCH_MAX_PAGE_SIZE).contains(&u64::from(input.limit))
        && (1..=CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT).contains(&(input.snippet_limit as usize))
}

fn search_transcripts<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<crate::workspace_reads::SearchTranscriptsRequest, D::Error> {
    let input = crate::workspace_reads::SearchTranscriptsRequest::deserialize(deserializer)?;
    accepts_script_search(&input)
        .then_some(input)
        .ok_or_else(|| serde::de::Error::custom("invalid script transcript search"))
}

pub fn accepts_script_read<Id>(input: &crate::workspace_reads::ReadChatRequest<Id>) -> bool {
    use crate::transcript_entry_categories::{
        TRANSCRIPT_ENTRY_OPTIONAL_CATEGORIES, canonical_transcript_entry_optional_categories,
    };
    use crate::workspace_reads::READ_CHAT_MAX_CONTEXT;
    input.text_limit != Some(0)
        && input.included_categories.len() <= TRANSCRIPT_ENTRY_OPTIONAL_CATEGORIES.len()
        && input.included_categories
            == canonical_transcript_entry_optional_categories(
                input.included_categories.iter().copied(),
            )
        && input.transcript_view_id.as_ref().is_none_or(|view| {
            !view.trim().is_empty() && view.len() <= 512 && !view.chars().any(char::is_control)
        })
        && match input.ordinal {
            Some(ordinal) => {
                (1..9_007_199_254_740_991).contains(&ordinal)
                    && input.limit.is_none()
                    && input.before <= READ_CHAT_MAX_CONTEXT
                    && input.after <= READ_CHAT_MAX_CONTEXT
            }
            None => {
                input.before == 0
                    && input.after == 0
                    && input
                        .limit
                        .is_none_or(|limit| (1..=READ_CHAT_MAX_CONTEXT).contains(&limit))
            }
        }
}

fn read_chat<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<crate::workspace_reads::ReadChatRequest, D::Error> {
    let input = crate::workspace_reads::ReadChatRequest::deserialize(deserializer)?;
    accepts_script_read(&input)
        .then_some(input)
        .ok_or_else(|| serde::de::Error::custom("invalid script transcript window"))
}

impl ScriptCall {
    pub fn digest(&self) -> Result<String, serde_json::Error> {
        let bytes = garcon_js::json::to_vec(self)?;
        let mut digest = Sha256::new();
        digest.update(b"garcon.script.call.v1\0");
        digest.update(bytes);
        Ok(format!("{:x}", digest.finalize()))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScriptAnswer {
    pub index: u32,
    pub call_digest: String,
    pub outcome: ScriptOutcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "detail",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum ScriptOutcome {
    Success(ScriptCallResult),
    Refused { message: String },
    Unknown { message: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScriptCallResult {
    PreambleData {},
    ChatId {
        chat_id: String,
    },
    StartChat(ScriptChatTurn),
    StartChildChat(ScriptChatTurn),
    ResumeChat(ScriptChatTurn),
    ResumeChildChat(ScriptChatTurn),
    ReplyParent(ScriptReplyParentResult),
    WatchChildTurns(ScriptWatchTurnsResult),
    GetChildTurn(ScriptGetTurnResult),
    WatchTurns(ScriptWatchTurnsResult),
    GetTurn(ScriptGetTurnResult),
    ArchiveChildChat(ScriptChatReceipt),
    StopChat(ScriptChatReceipt),
    StopChildChat(ScriptChatReceipt),
    DeleteChildChat(ScriptChatReceipt),
    SendMessage {
        recipients: Vec<ScriptMessageReceipt>,
    },
    ListSavedWorkflows(WorkflowPage<SavedWorkflow>),
    GetSavedWorkflow(WorkflowSource),
    CreateSavedWorkflow(SavedWorkflow),
    UpdateSavedWorkflow(SavedWorkflow),
    DeleteSavedWorkflow(SavedWorkflow),
    StartChildWorkflow(WorkflowReceipt),
    ListChildWorkflows(WorkflowPage<WorkflowSummary>),
    GetChildWorkflow(Box<ScriptWorkflowRun>),
    AnswerChildWorkflow(WorkflowReceipt),
    RetryChildWorkflow(WorkflowReceipt),
    StopChildWorkflow(WorkflowReceipt),
    ListChildChats(ScriptChatListPage),
    ListChats(ScriptChatListPage),
    SearchTranscripts(
        #[serde(deserialize_with = "crate::chat_search::deserialize_workspace_search")]
        Box<crate::chat_search::ChatSearchResponse>,
    ),
    ReadChat(crate::workspace_reads::ReadChatWindow),
    AddRow(ScriptAddRowResult),
    AddChatRow(ScriptAddRowResult),
    ChatStatus(ScriptChatStatusResult),
    ListAgents(ScriptListAgentsResult),
    ListModels(ScriptListModelsResult),
    GetSnippet {
        entry: Box<SnippetEntry>,
    },
    CheckScript {
        check: ScriptCheck,
    },
    CreateTextSnippet(SnippetReceipt),
    CreateScriptSnippet(SnippetReceipt),
    UpdateSnippet(SnippetReceipt),
    ListPreambles(ScriptListPreamblesResult),
    RenameChat(ScriptRenameChatResult),
    ArchiveChat(ScriptArchiveChatResult),
    UnarchiveChat(ScriptUnarchiveChatResult),
    PinChat(ScriptPinChatResult),
    UnpinChat(ScriptUnpinChatResult),
    SetChatTags(ScriptSetChatTagsResult),
    ListSchedules(ScriptListSchedulesResult),
    GetSchedule(ScriptGetScheduleResult),
    ScheduleHistory(ScriptScheduleHistoryResult),
    CreateSchedule(ScriptCreateScheduleResult),
    UpdateSchedule(ScriptUpdateScheduleResult),
    EnableSchedule(ScriptEnableScheduleResult),
    DisableSchedule(ScriptDisableScheduleResult),
    DeleteSchedule(ScriptDeleteScheduleResult),
    ExportFile(ScriptExportFile),
    ExportChat(ScriptExportChatResult),
    ExportHandoff(ScriptExportHandoffResult),
    ForkChat(ScriptForkChatResult),
    AnswerPermission(ScriptAnswerReceipt),
    AnswerQuestion(ScriptAnswerReceipt),
    TicketWrite(crate::garcon_ticket_result::TicketMutationReceipt),
    TicketList(crate::tickets::TicketPage),
    TicketRead(Box<crate::tickets::TicketDetail>),
    TicketHistory(crate::tickets::TicketSequencePage<crate::tickets::TicketActivity>),
}

struct SizeLimit<W> {
    writer: W,
    remaining: usize,
}

impl<W: Write> Write for SizeLimit<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::Error::other("script encoding exceeds the size limit"));
        }
        let written = self.writer.write(bytes)?;
        self.remaining -= written;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

pub fn script_fits_encoded(value: &(impl Serialize + ?Sized), max_bytes: usize) -> bool {
    script_encoded_len(value, max_bytes).is_some()
}

pub fn script_encoded_len(value: &(impl Serialize + ?Sized), max_bytes: usize) -> Option<usize> {
    let mut limit = SizeLimit {
        writer: io::sink(),
        remaining: max_bytes,
    };
    serde_json::to_writer(&mut limit, value).ok()?;
    Some(max_bytes - limit.remaining)
}

pub fn script_encode_json(value: &(impl Serialize + ?Sized), max_bytes: usize) -> Option<String> {
    let mut limit = SizeLimit {
        writer: Vec::new(),
        remaining: max_bytes,
    };
    serde_json::to_writer(&mut limit, value).ok()?;
    String::from_utf8(limit.writer).ok()
}
