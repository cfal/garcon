use std::fmt;
use std::ops::Deref;
use std::rc::Rc;

use garcon_interface::resources::ExecutorResult;
use garcon_js::json::{Opaque, is_truthy};
use serde::Serialize;
use serde_json::{Map, Value};

use super::json_values::member;

pub(crate) type AcpSessionNewResult = Value;

pub type AcpSessionPromptResult = Value;

pub(crate) type AcpSessionLoadResult = Value;

pub(crate) type AcpInitializeResult = Value;

pub type AcpSessionUpdateNotification = Map<String, Value>;

#[derive(Debug, Clone, PartialEq)]
pub enum AcpJsonRpcId {
    Number(f64),
    String(String),
}

impl AcpJsonRpcId {
    pub fn of(value: &Value) -> Option<Self> {
        match value {
            Value::Number(_) => garcon_js::json::as_number(value).map(Self::Number),
            Value::String(text) => Some(Self::String(text.clone())),
            _ => None,
        }
    }
}

impl fmt::Display for AcpJsonRpcId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(number) => formatter.write_str(&garcon_js::number_to_string(*number)),
            Self::String(text) => formatter.write_str(text),
        }
    }
}

pub fn is_json_rpc_id(value: &Value) -> bool {
    AcpJsonRpcId::of(value).is_some()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpInitializeParams {
    pub protocol_version: u8,
    pub client_info: AcpClientInfo,
    pub client_capabilities: Opaque,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<Opaque>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpClientInfo {
    pub name: String,
    pub version: String,
}

pub fn garcon_initialize_params(options: Option<&Value>) -> ExecutorResult<AcpInitializeParams> {
    let absent = Value::Object(Map::new());
    let options = options.unwrap_or(&absent);
    let client_capabilities = member(options, "clientCapabilities", "options.clientCapabilities")?
        .filter(|value| !value.is_null())
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let mcp_servers = member(options, "mcpServers", "options.mcpServers")?
        .filter(|value| is_truthy(value))
        .cloned();
    Ok(AcpInitializeParams {
        protocol_version: 1,
        client_info: AcpClientInfo {
            name: "garcon".to_owned(),
            version: "1.0.0".to_owned(),
        },
        client_capabilities: Opaque::from_value(client_capabilities),
        mcp_servers: mcp_servers.map(Opaque::from_value),
    })
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AcpJsonRpcMessage {
    json: Rc<Opaque>,
    frame_bytes: usize,
}

impl Deref for AcpJsonRpcMessage {
    type Target = Value;

    fn deref(&self) -> &Value {
        &self.json
    }
}

impl AcpJsonRpcMessage {
    pub(super) fn parse(line: &str) -> Result<Self, serde_json::Error> {
        Ok(Self {
            json: Rc::new(Opaque::parse(line)?),
            frame_bytes: line.len(),
        })
    }

    pub fn frame_bytes(&self) -> usize {
        self.frame_bytes
    }

    pub fn into_params(self) -> Option<Value> {
        let mut value = Rc::unwrap_or_clone(self.json).into_value();
        value.as_object_mut()?.remove("params")
    }

    pub fn read_id(&self) -> ExecutorResult<Option<AcpJsonRpcId>> {
        Ok(member(self, "id", "message.id")?.and_then(AcpJsonRpcId::of))
    }

    pub fn id(&self) -> Option<AcpJsonRpcId> {
        self.get("id").and_then(AcpJsonRpcId::of)
    }

    pub fn method(&self) -> Option<&str> {
        self.get("method").and_then(Value::as_str)
    }

    pub fn params(&self) -> &Value {
        self.get("params").unwrap_or(&Value::Null)
    }

    pub fn has(&self, key: &str) -> bool {
        self.as_object()
            .is_some_and(|entries| entries.contains_key(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_interface::diagnostics::error_metadata;
    use serde_json::json;

    #[test]
    fn an_id_is_a_number_or_a_string() {
        assert!(is_json_rpc_id(&json!(1.5)));
        assert!(is_json_rpc_id(&json!("")));
        for value in [Value::Null, json!(true), json!([]), json!({})] {
            assert!(!is_json_rpc_id(&value));
        }
        assert_eq!(AcpJsonRpcId::Number(1.0), AcpJsonRpcId::Number(1.0));
        assert_eq!(AcpJsonRpcId::Number(-0.0), AcpJsonRpcId::Number(0.0));
        assert_ne!(
            AcpJsonRpcId::Number(1.0),
            AcpJsonRpcId::String("1".to_owned())
        );
        assert_eq!(AcpJsonRpcId::Number(-0.0).to_string(), "0");
        assert_eq!(AcpJsonRpcId::Number(1e21).to_string(), "1e+21");
        assert_eq!(AcpJsonRpcId::String("a".to_owned()).to_string(), "a");
    }

    #[test]
    fn a_null_message_has_no_member_to_read() {
        let message = AcpJsonRpcMessage::parse("null").unwrap();
        let error = message.read_id().unwrap_err();
        assert_eq!(error_metadata(error.as_ref()).name, "Error");
        assert_eq!(
            error.to_string(),
            "null is not an object (evaluating 'message.id')"
        );
    }

    #[test]
    fn a_message_reads_only_the_members_the_agent_sent() {
        let line = r#"{"jsonrpc":"2.0","id":"permission-1","method":"session/request_permission","params":{"sessionId":"session-1"}}"#;
        let request = AcpJsonRpcMessage::parse(line).unwrap();
        assert_eq!(request.frame_bytes(), line.len());
        assert_eq!(
            request.read_id().unwrap(),
            Some(AcpJsonRpcId::String("permission-1".to_owned()))
        );
        assert_eq!(request.method(), Some("session/request_permission"));
        assert_eq!(request.params()["sessionId"], "session-1");
        assert!(!request.has("result"));
        assert!(!request.has("error"));
        assert_eq!(
            request.into_params(),
            Some(json!({"sessionId":"session-1"}))
        );

        let reply = AcpJsonRpcMessage::parse(r#"{"id":1,"result":null}"#).unwrap();
        assert_eq!(reply.read_id().unwrap(), Some(AcpJsonRpcId::Number(1.0)));
        assert!(reply.has("result"));
        assert_eq!(reply.method(), None);
        assert_eq!(reply.params(), &Value::Null);
        assert_eq!(reply.id(), reply.read_id().unwrap());

        let other = AcpJsonRpcMessage::parse("42").unwrap();
        assert_eq!(other.read_id().unwrap(), None);
        assert_eq!(other.id(), None);
        assert!(!other.has("result"));
    }

    #[test]
    fn a_null_option_object_is_not_an_option() {
        let options = json!(null);
        let error = garcon_initialize_params(Some(&options)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "null is not an object (evaluating 'options.clientCapabilities')"
        );
    }
}
