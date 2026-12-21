use serde::{Deserialize, Deserializer, de::Error as _};
use serde_json::{Map, Value};

use crate::command_request_validation::CommandRequestValidationError;
use crate::user_message_presentation::{UserMessagePresentation, parse_user_message_presentation};

pub(crate) const QUESTION_REPLY_REQUIRES_DIRECT_ADMISSION: &str =
    "Question replies require direct run or steer admission";

#[derive(Default)]
pub(crate) struct NoQuestionReply;

impl<'de> Deserialize<'de> for NoQuestionReply {
    fn deserialize<D: Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        Err(D::Error::custom(QUESTION_REPLY_REQUIRES_DIRECT_ADMISSION))
    }
}

pub fn reject_question_reply(
    body: &Map<String, Value>,
) -> Result<(), CommandRequestValidationError> {
    if body.contains_key("questionReply") {
        Err(CommandRequestValidationError::new(
            QUESTION_REPLY_REQUIRES_DIRECT_ADMISSION,
        ))
    } else {
        Ok(())
    }
}

pub fn parse_command_user_message_presentation(
    value: Option<&Value>,
) -> Result<Option<UserMessagePresentation>, CommandRequestValidationError> {
    parse_user_message_presentation(value)
        .map_err(|error| CommandRequestValidationError::new(error.to_string()))
}
