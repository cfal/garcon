pub use garcon_contract::script::{
    SCRIPT_MAX_CALLS, ScriptFailureDetail, ScriptFunction, ScriptSyntaxConstruct,
};
pub use garcon_contract::script_library::{
    MAX_LIBRARY_BYTES, MAX_SELECTED_BYTES, ScriptLibrary, is_script_builtin, is_script_method,
    valid_group, valid_library_id,
};
pub use garcon_contract::script_result::MAX_SCRIPT_DIAGNOSTIC_BYTES;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
pub type Bundle = BTreeMap<String, String>;
pub trait EvaluatorPass {
    fn advance(&mut self, command: Command) -> Result<Event, PassFailure>;
    fn close(self: Box<Self>) -> Result<(), PassFailure>;
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Profile {
    Interactive,
    EmitOnly,
    Inspect,
    Workflow,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum PassFailure {
    Busy,
    Unavailable,
    Protocol,
    MemoryLimit,
    DeadlineExceeded,
    Cancelled,
    Crash,
    Io,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum DiagnosticCode {
    Syntax,
    Runtime,
    DataLimit,
    InvalidArgument,
    InvalidResult,
    InvalidChatData,
    MemoryLimit,
    DeadlineExceeded,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Packet<T> {
    pub revision: u32,
    pub pass_id: String,
    pub sequence: u32,
    pub body: T,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, tag = "kind")]
pub enum Command {
    Begin { input: Box<PassInput> },
    Reply { call: u32, value: HostValue },
    Park { call: u32 },
    Resolve { call: u32, value: HostValue },
    End {},
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, tag = "kind")]
pub enum Event {
    Call { request: Box<ProposedCall> },
    Waiting { pending: Vec<u32> },
    Finished { output: Box<PassOutput> },
    Failed { diagnostic: EvalDiagnostic },
    Closed {},
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, tag = "kind")]
pub enum PassInput {
    Interactive {
        answered: usize,
        source: String,
        libraries: Vec<ScriptLibrary>,
        args: Value,
        chat_data: Option<Value>,
    },
    EmitOnly {
        source: String,
    },
    Inspect {
        entry: String,
        bundle: Bundle,
    },
    Workflow {
        entry: String,
        bundle: Bundle,
        inputs: Value,
        run_id: String,
    },
}

impl PassInput {
    pub fn profile(&self) -> Profile {
        match self {
            Self::Interactive { .. } => Profile::Interactive,
            Self::EmitOnly { .. } => Profile::EmitOnly,
            Self::Inspect { .. } => Profile::Inspect,
            Self::Workflow { .. } => Profile::Workflow,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, tag = "kind")]
pub enum PassOutput {
    Interactive {
        silent: bool,
        fallthrough: bool,
        value: Value,
        chat_data: Option<Value>,
    },
    EmitOnly {},
    Inspect {},
    Workflow {
        value: Value,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvalDiagnostic {
    pub code: DiagnosticCode,
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<ScriptFailureDetail>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProposedCall {
    pub call: u32,
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub receiver: Option<String>,
    pub method: Method,
    pub args: Vec<Argument>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, tag = "kind")]
pub enum Method {
    Script {
        name: String,
        chat_data: Option<Value>,
    },
    Emit {},
    Declaration {
        name: String,
    },
    Operation {
        name: String,
    },
    Group {
        name: String,
    },
    Delivery {},
    BranchDone {},
}

impl Method {
    pub fn can_park(&self) -> bool {
        matches!(self, Self::Operation { .. } | Self::Delivery {})
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, tag = "kind")]
pub enum Argument {
    Data { value: Value },
    Ref { key: String },
    Patch { value: Value, clear: Vec<String> },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, tag = "kind")]
pub enum HostValue {
    Checkpoint {
        value: Option<Value>,
        key: String,
        display: String,
    },
    Data {
        value: Value,
    },
    Ack {},
    Ref {
        key: String,
    },
    Result {
        value: Value,
        checkpoint: String,
    },
    Delivery {
        value: Value,
        keys: Vec<String>,
    },
    Refs {
        keys: Vec<String>,
    },
}
