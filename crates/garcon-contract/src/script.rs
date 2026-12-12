use std::io::{self, Write};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod value;
pub use value::{ScriptObject, ScriptValue, object_depth_is_valid};

pub const SCRIPT_VERSION: u32 = 1;
pub const SCRIPT_MAX_CALLS: usize = 16;
pub const SCRIPT_MAX_SOURCE_BYTES: usize = 64 << 10;
pub const SCRIPT_MAX_VALUE_BYTES: usize = 64 << 10;
pub const SCRIPT_MAX_PREFIX_BYTES: usize = 256 << 10;
pub const SCRIPT_MAX_STEP_BYTES: usize = 512 << 10;
pub const SCRIPT_MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScriptStepRequest {
    pub version: u32,
    pub source: String,
    pub profile: ScriptProfile,
    pub answers: Vec<ScriptAnswer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ScriptProfile {
    Interactive {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        persist: Option<ScriptObject>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args: Option<ScriptObject>,
    },
    EmitOnly,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ScriptStepReply {
    Need {
        index: u32,
        call: ScriptCall,
    },
    Done {
        result: ScriptReturn,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        persist: Option<ScriptObject>,
    },
    Emitted {
        items: Vec<ScriptSignal>,
    },
    Failed {
        code: ScriptErrorCode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum ScriptReturn {
    Silent,
    Null,
    Value(ScriptValue),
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
    LuaSyntax,
    LuaRuntime,
    HostRefused,
    HostUnknown,
    ResultArity,
    InvalidResult,
    ResultTooLarge,
    InvalidPersist,
    InstructionLimit,
    MemoryLimit,
    DepthLimit,
    DeadlineExceeded,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScriptCall {
    ChatId,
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
    ChatId { chat_id: String },
}

struct SizeLimit(usize);

impl Write for SizeLimit {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("script encoding exceeds the size limit"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn script_fits_encoded(value: &(impl Serialize + ?Sized), max_bytes: usize) -> bool {
    serde_json::to_writer(SizeLimit(max_bytes), value).is_ok()
}
