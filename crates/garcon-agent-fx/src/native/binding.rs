use std::error::Error;

use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    transcript::{AgentChatReference, AgentNativeSessionRef, AgentTranscriptSourceLocation},
};
use garcon_js::json::Opaque;
use serde_json::{Map, Value};

use crate::{config::FX_AGENT_ID, policy::create_fx_native_path};

const SCHEMA_VERSION: u64 = 1;
const MAX_SESSION_ID_BYTES: usize = 255;
const STORE_RESERVED_NAME: &str = "v2";
const CLI_TARGETS: [&str; 2] = ["last", "current"];
const LIVE_KEYS: [&str; 3] = ["path", "agentSessionId", "modelEndpointId"];
const SESSION_ID: &str = "sessionId";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FxNativeBinding {
    pub session_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FxBindingProblem {
    Absent,
    Foreign,
    InvalidSessionId,
    Mismatch,
}

impl FxBindingProblem {
    fn describe(self) -> (&'static str, &'static str) {
        match self {
            Self::Absent => ("This chat has no fx session to load.", "no-session"),
            Self::Foreign => (
                "This chat's fx session binding is not valid for this agent.",
                "invalid-binding",
            ),
            Self::InvalidSessionId => (
                "This chat's fx session id is not a saved root session.",
                "invalid-session-id",
            ),
            Self::Mismatch => (
                "This chat's fx session binding does not match its selected session.",
                "binding-mismatch",
            ),
        }
    }
}

pub(crate) fn binding_failure(problem: FxBindingProblem) -> Box<dyn Error> {
    let (message, reason) = problem.describe();
    AgentIntegrationError::new(
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE,
        message,
        false,
        Some(history_reason(reason)),
    )
    .into()
}

pub(crate) fn history_reason(reason: &str) -> Map<String, Value> {
    Map::from_iter([(
        "nativeHistoryReason".to_owned(),
        Value::String(reason.to_owned()),
    )])
}

pub(crate) fn is_root_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SESSION_ID_BYTES
        && !id.starts_with('-')
        && !matches!(id, "." | "..")
        && !STORE_RESERVED_NAME.eq_ignore_ascii_case(id)
        && !CLI_TARGETS
            .iter()
            .any(|target| target.eq_ignore_ascii_case(id))
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

pub(crate) fn source_location(binding: &FxNativeBinding) -> AgentTranscriptSourceLocation {
    AgentTranscriptSourceLocation::ProviderReference {
        value: binding.session_id.clone(),
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FxNativeSessionCodec;

impl FxNativeSessionCodec {
    pub(crate) fn is_opaque(reference: &AgentNativeSessionRef) -> bool {
        reference.owner_id == FX_AGENT_ID
            && reference.schema_version == SCHEMA_VERSION
            && reference.value.get(SESSION_ID).is_some()
    }

    pub(crate) fn reference(
        binding: &FxNativeBinding,
    ) -> Result<AgentNativeSessionRef, FxBindingProblem> {
        if !is_root_session_id(&binding.session_id) {
            return Err(FxBindingProblem::InvalidSessionId);
        }
        Ok(AgentNativeSessionRef {
            owner_id: FX_AGENT_ID.to_owned(),
            schema_version: SCHEMA_VERSION,
            value: Opaque::from_value(json_object(
                SESSION_ID,
                Value::String(binding.session_id.clone()),
            )),
        })
    }

    pub(crate) fn decode(
        reference: Option<&AgentNativeSessionRef>,
    ) -> Result<FxNativeBinding, FxBindingProblem> {
        let Some(reference) = reference else {
            return Err(FxBindingProblem::Absent);
        };
        let fields = match reference.value.as_value() {
            Value::Object(fields) => fields,
            _ => return Err(FxBindingProblem::Foreign),
        };
        if reference.owner_id != FX_AGENT_ID || reference.schema_version != SCHEMA_VERSION {
            return Err(FxBindingProblem::Foreign);
        }
        if Self::is_opaque(reference) {
            if fields.len() != 1 {
                return Err(FxBindingProblem::Foreign);
            }
            return Ok(FxNativeBinding {
                session_id: validated_root_id(&fields[SESSION_ID])?.to_owned(),
            });
        }
        if let Some(agent_session_id) = fields.get("agentSessionId") {
            let Some(path) = fields.get("path") else {
                return Err(FxBindingProblem::Foreign);
            };
            let session_id = validated_root_id(agent_session_id)?;
            let marker = create_fx_native_path(session_id);
            let only_live = fields.keys().all(|key| LIVE_KEYS.contains(&key.as_str()));
            let valid_endpoint = matches!(
                fields.get("modelEndpointId"),
                None | Some(Value::Null) | Some(Value::String(_))
            );
            if !only_live || !valid_endpoint || path.as_str() != marker.as_deref() {
                return Err(FxBindingProblem::Foreign);
            }
            return Ok(FxNativeBinding {
                session_id: session_id.to_owned(),
            });
        }
        Err(FxBindingProblem::Foreign)
    }

    pub(crate) fn resolve(
        chat: &AgentChatReference,
    ) -> Result<Option<FxNativeBinding>, FxBindingProblem> {
        let selected = chat.agent_session_id.as_deref().filter(|id| !id.is_empty());
        if let Some(reference) = chat.native_session.as_ref() {
            let binding = Self::decode(Some(reference))?;
            return match selected {
                Some(selected) if selected != binding.session_id => Err(FxBindingProblem::Mismatch),
                _ => Ok(Some(binding)),
            };
        }
        Ok(match selected {
            Some(id) if is_root_session_id(id) => Some(FxNativeBinding {
                session_id: id.to_owned(),
            }),
            Some(_) => return Err(FxBindingProblem::InvalidSessionId),
            None => None,
        })
    }
}

fn validated_root_id(value: &Value) -> Result<&str, FxBindingProblem> {
    value
        .as_str()
        .filter(|id| is_root_session_id(id))
        .ok_or(FxBindingProblem::InvalidSessionId)
}

fn json_object(key: &str, value: Value) -> Value {
    Value::Object(Map::from_iter([(key.to_owned(), value)]))
}

#[cfg(test)]
mod tests {
    use garcon_agents_common::native_session::path_native_session::{
        PathNativeSessionCodec, PathNativeSessionValue,
    };
    use garcon_contract::agent_integration::AgentSettingsEnvelope;
    use serde_json::json;

    use super::*;

    const ROOT: &str = "ZD7QdNFMq8P7";

    fn problem(error: &(dyn Error + 'static)) -> FxBindingProblem {
        let reason = error
            .downcast_ref::<AgentIntegrationError>()
            .and_then(|error| {
                error
                    .details
                    .as_ref()
                    .and_then(|details| details["nativeHistoryReason"].as_str())
            });
        match reason {
            Some("no-session") => FxBindingProblem::Absent,
            Some("invalid-binding") => FxBindingProblem::Foreign,
            Some("invalid-session-id") => FxBindingProblem::InvalidSessionId,
            Some("binding-mismatch") => FxBindingProblem::Mismatch,
            _ => panic!("unexpected binding failure: {error:?}"),
        }
    }

    fn reference(value: Value) -> AgentNativeSessionRef {
        AgentNativeSessionRef {
            owner_id: FX_AGENT_ID.to_owned(),
            schema_version: 1,
            value: Opaque::from_value(value),
        }
    }

    fn live(id: &str) -> AgentNativeSessionRef {
        PathNativeSessionCodec::new(FX_AGENT_ID)
            .encode(PathNativeSessionValue {
                path: create_fx_native_path(id),
                agent_session_id: Some(id.to_owned()),
                model_endpoint_id: None,
            })
            .ok_or(FxBindingProblem::Foreign)
            .unwrap()
    }

    fn chat(
        native_session: Option<AgentNativeSessionRef>,
        agent_session_id: Option<&str>,
    ) -> AgentChatReference {
        AgentChatReference {
            chat_id: "synthetic-chat".to_owned(),
            agent_id: FX_AGENT_ID.to_owned(),
            agent_session_id: agent_session_id.map(str::to_owned),
            project_path: "/synthetic/project".to_owned(),
            model: "synthetic/model".to_owned(),
            native_session,
            carry_over_revision: "revision".to_owned(),
            native_seed_receipt: None,
            settings: AgentSettingsEnvelope {
                owner_id: FX_AGENT_ID.to_owned(),
                schema_version: 1,
                values: Opaque::from_value(json!({})),
            },
        }
    }

    #[test]
    fn accepts_only_ids_fx_can_have_saved_as_a_root_session() {
        for id in [
            ROOT,
            "1786460757753-1786460757753277000-ef75d8fd94fdab1",
            "a",
            "session.v3",
            ".hidden-session",
            "session..branch",
            "resume",
            "v2x",
        ] {
            assert!(is_root_session_id(id), "{id}");
        }
        for id in [
            "",
            ".",
            "..",
            "last",
            "LAST",
            "current",
            "v2",
            "V2",
            "-flag",
            "../escape",
            "/absolute/path",
            "a/b",
            "a b",
            "a\nb",
            "bad/id",
            "child:1",
            "日本語",
        ] {
            assert!(!is_root_session_id(id), "{id}");
        }
        assert!(!is_root_session_id(&"a".repeat(256)));
        assert!(is_root_session_id(&"a".repeat(255)));
    }

    #[test]
    fn opaque_binding_round_trips_the_actual_root_id_and_nothing_else() {
        let binding = FxNativeBinding {
            session_id: ROOT.to_owned(),
        };
        let encoded = FxNativeSessionCodec::reference(&binding).unwrap();
        assert_eq!(encoded.owner_id, FX_AGENT_ID);
        assert_eq!(encoded.schema_version, 1);
        assert_eq!(encoded.value.as_value(), &json!({"sessionId": ROOT}));
        assert!(FxNativeSessionCodec::is_opaque(&encoded));
        let wire = serde_json::to_string(&encoded).unwrap();
        let restored: AgentNativeSessionRef = garcon_js::json::from_str(&wire).unwrap();
        assert_eq!(
            FxNativeSessionCodec::decode(Some(&restored)).unwrap(),
            binding
        );
        for id in ["", "last", "../escape", "child/name", "-x"] {
            assert_eq!(
                FxNativeSessionCodec::reference(&FxNativeBinding {
                    session_id: id.to_owned(),
                })
                .unwrap_err(),
                FxBindingProblem::InvalidSessionId
            );
        }
    }

    #[test]
    fn accepts_the_live_binding_the_shared_acp_runtime_writes_and_no_other_path() {
        let binding = FxNativeSessionCodec::decode(Some(&live(ROOT))).unwrap();
        assert_eq!(binding.session_id, ROOT);
        assert!(!FxNativeSessionCodec::is_opaque(&live(ROOT)));
        for value in [
            json!({"path": "!fx:other-session", "agentSessionId": ROOT}),
            json!({"path": "/real/file.jsonl", "agentSessionId": ROOT}),
            json!({"path": format!("!claude:{ROOT}"), "agentSessionId": ROOT}),
            json!({"path": format!("!fx:{ROOT}"), "agentSessionId": ROOT, "extra": 1}),
            json!({"agentSessionId": ROOT}),
            json!({"path": format!("!fx:{ROOT}")}),
            json!({"path": format!("!fx:{ROOT}"), "agentSessionId": ROOT, "sessionId": ROOT}),
            json!({}),
            json!([]),
            Value::Null,
        ] {
            assert_eq!(
                FxNativeSessionCodec::decode(Some(&reference(value.clone()))).unwrap_err(),
                FxBindingProblem::Foreign,
                "{value}"
            );
        }
        let reserved = reference(json!({"path": format!("!fx:{ROOT}"), "agentSessionId": "last"}));
        assert_eq!(
            FxNativeSessionCodec::decode(Some(&reserved)).unwrap_err(),
            FxBindingProblem::InvalidSessionId
        );
        let mut foreign = live(ROOT);
        foreign.owner_id = "claude".to_owned();
        assert_eq!(
            FxNativeSessionCodec::decode(Some(&foreign)).unwrap_err(),
            FxBindingProblem::Foreign
        );
        let mut schema = live(ROOT);
        schema.schema_version = 2;
        assert_eq!(
            FxNativeSessionCodec::decode(Some(&schema)).unwrap_err(),
            FxBindingProblem::Foreign
        );
    }

    #[test]
    fn refuses_malformed_or_fork_era_opaque_bindings() {
        for value in [
            json!({"sessionId": "a/b"}),
            json!({"sessionId": ""}),
            json!({"sessionId": ROOT, "fork": {"owned": true}}),
            json!({"sessionId": ROOT, "fork": null}),
            json!({"sessionId": ROOT, "path": format!("!fx:{ROOT}")}),
            json!({"sessionId": 7}),
        ] {
            assert!(
                FxNativeSessionCodec::decode(Some(&reference(value.clone()))).is_err(),
                "{value}"
            );
        }
        assert_eq!(
            FxNativeSessionCodec::decode(Some(&reference(json!({"sessionId": "../escape"}))))
                .unwrap_err(),
            FxBindingProblem::InvalidSessionId
        );
        assert_eq!(
            FxNativeSessionCodec::decode(None).unwrap_err(),
            FxBindingProblem::Absent
        );
    }

    #[test]
    fn resolves_a_chat_from_either_binding_shape() {
        let opaque = FxNativeSessionCodec::reference(&FxNativeBinding {
            session_id: ROOT.to_owned(),
        })
        .unwrap();
        assert_eq!(
            FxNativeSessionCodec::resolve(&chat(Some(opaque), Some(ROOT))).unwrap(),
            Some(FxNativeBinding {
                session_id: ROOT.to_owned()
            })
        );
        assert_eq!(
            FxNativeSessionCodec::resolve(&chat(Some(live(ROOT)), Some(ROOT))).unwrap(),
            Some(FxNativeBinding {
                session_id: ROOT.to_owned()
            })
        );
        assert_eq!(
            FxNativeSessionCodec::resolve(&chat(Some(live(ROOT)), None))
                .unwrap()
                .unwrap()
                .session_id,
            ROOT
        );
        assert_eq!(
            FxNativeSessionCodec::resolve(&chat(None, Some(ROOT))).unwrap(),
            Some(FxNativeBinding {
                session_id: ROOT.to_owned()
            })
        );
        assert_eq!(
            FxNativeSessionCodec::resolve(&chat(None, None)).unwrap(),
            None
        );
        assert_eq!(
            FxNativeSessionCodec::resolve(&chat(None, Some(""))).unwrap(),
            None
        );
    }

    #[test]
    fn refuses_a_chat_whose_binding_and_selected_session_disagree() {
        assert_eq!(
            FxNativeSessionCodec::resolve(&chat(Some(live(ROOT)), Some("other-session")))
                .unwrap_err(),
            FxBindingProblem::Mismatch
        );
        assert_eq!(
            FxNativeSessionCodec::resolve(&chat(None, Some("../escape"))).unwrap_err(),
            FxBindingProblem::InvalidSessionId
        );
    }

    #[test]
    fn describes_the_session_by_reference_never_by_a_file() {
        let location = source_location(&FxNativeBinding {
            session_id: ROOT.to_owned(),
        });
        assert_eq!(
            location,
            AgentTranscriptSourceLocation::ProviderReference {
                value: ROOT.to_owned()
            }
        );
    }

    #[test]
    fn names_each_binding_failure_with_a_stable_reason() {
        for (expected, reason) in [
            (FxBindingProblem::Absent, "no-session"),
            (FxBindingProblem::Foreign, "invalid-binding"),
            (FxBindingProblem::InvalidSessionId, "invalid-session-id"),
            (FxBindingProblem::Mismatch, "binding-mismatch"),
        ] {
            let error = binding_failure(expected);
            assert_eq!(problem(error.as_ref()), expected);
            let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
            assert_eq!(
                error.code,
                AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
            );
            assert!(!error.retryable);
            assert_eq!(error.message, expected.describe().0);
            assert_eq!(
                error.details.as_ref().unwrap()["nativeHistoryReason"],
                reason
            );
        }
    }
}
