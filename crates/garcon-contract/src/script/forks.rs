use serde::{Deserialize, Serialize};

use crate::chat_id::ChatId;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptForkChat {
    pub chat_id: ChatId,
    #[serde(default)]
    pub allow_handoff_fork: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptForkChatResult {
    pub chat_id: ChatId,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json, to_value};

    #[test]
    fn fork_requires_an_id_and_explicit_boolean_handoff_consent() {
        let id = "1795810498301000";
        let input: ScriptForkChat = from_value(json!({"chat_id":id})).unwrap();
        assert_eq!(input.chat_id.as_str(), id);
        assert!(!input.allow_handoff_fork);
        for invalid in [
            json!({}),
            json!({"chat_id":"invalid"}),
            json!({"chat_id":id,"allow_handoff_fork":null}),
            json!({"chat_id":id,"allow_handoff_fork":1}),
            json!({"chat_id":id,"prompt":"start"}),
            json!({"chat_id":id,"permission_mode":"default"}),
            json!({"chat_id":id,"up_to_ordinal":1}),
        ] {
            assert!(from_value::<ScriptForkChat>(invalid).is_err());
        }
        assert_eq!(
            to_value(ScriptForkChatResult {
                chat_id: input.chat_id
            })
            .unwrap(),
            json!({"chat_id":id})
        );
    }
}
