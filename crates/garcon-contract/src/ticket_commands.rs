use std::error::Error;

use garcon_js::OptionalNullable;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::{
    ticket_query::{parse_ticket_history_query, parse_ticket_list_query, parse_ticket_read_query},
    ticket_validation::*,
    tickets::*,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketCreateFields<Project> {
    pub title: String,
    pub description: String,
    pub priority: TicketPriority,
    pub labels: Vec<String>,
    pub assignee: Option<TicketOwner>,
    pub parent_id: Option<String>,
    #[serde(flatten)]
    pub project: Project,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CreateProject {
    pub project: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MarkupCreateProject {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TicketPatchStatus {
    Open,
    InProgress,
    InReview,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<TicketPriority>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub assignee: OptionalNullable<TicketOwner>,
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub parent_id: OptionalNullable<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<TicketPatchStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateTicketPayload {
    #[serde(flatten)]
    pub target: TicketMutationTarget,
    pub patch: TicketPatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketMutationTarget {
    pub ticket_id: String,
    pub expected_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketLinkTarget {
    #[serde(flatten)]
    pub target: TicketMutationTarget,
    pub target_id: String,
    pub target_revision: u64,
    pub kind: TicketLinkKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "action",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum TicketMutationPayload<Project = CreateProject> {
    Create {
        input: TicketCreateFields<Project>,
    },
    Update(UpdateTicketPayload),
    Claim(TicketMutationTarget),
    Release(TicketMutationTarget),
    Reopen(TicketMutationTarget),
    Close {
        #[serde(flatten)]
        target: TicketMutationTarget,
        resolution: TicketResolution,
        #[serde(skip_serializing_if = "Option::is_none")]
        comment: Option<String>,
    },
    Comment {
        ticket_id: String,
        body: String,
    },
    CommentEdit {
        #[serde(flatten)]
        target: TicketMutationTarget,
        comment_id: String,
        body: String,
    },
    CommentDelete {
        #[serde(flatten)]
        target: TicketMutationTarget,
        comment_id: String,
    },
    Link(TicketLinkTarget),
    Unlink(TicketLinkTarget),
}

pub type MarkupTicketMutationPayload = TicketMutationPayload<MarkupCreateProject>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpTicketMutationRequest {
    pub request_id: String,
    pub expected_store_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_chat_id: Option<String>,
    pub payload: TicketMutationPayload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub enum TicketReadPayload {
    List { query: TicketListQuery },
    Read { query: TicketReadQuery },
    History { query: TicketHistoryQuery },
}

impl TicketReadPayload {
    pub fn reparse(&self) -> Result<Self, Box<dyn Error>> {
        Ok(match self {
            Self::List { query } => Self::List {
                query: parse_ticket_list_query(&serde_json::to_value(query)?)?,
            },
            Self::Read { query } => Self::Read {
                query: parse_ticket_read_query(&serde_json::to_value(query)?)?,
            },
            Self::History { query } => Self::History {
                query: parse_ticket_history_query(&serde_json::to_value(query)?)?,
            },
        })
    }
}

macro_rules! ticket_actions {
    ($($variant:ident => $wire:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "kebab-case")]
        pub enum TicketAction { $($variant),+ }

        pub const TICKET_ACTIONS: &[&str] = &[$($wire),+];

        impl TicketAction {
            pub fn from_wire(value: &str) -> Option<Self> {
                match value { $($wire => Some(Self::$variant),)+ _ => None }
            }

            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $wire,)+ }
            }
        }
    };
}

ticket_actions! {
    Create => "create", Update => "update", Claim => "claim", Release => "release",
    Reopen => "reopen", Close => "close", Comment => "comment", CommentEdit => "comment-edit",
    CommentDelete => "comment-delete", Link => "link", Unlink => "unlink", List => "list",
    Read => "read", History => "history",
}

#[derive(Default)]
enum Field<T> {
    #[default]
    Missing,
    Invalid,
    Present(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Field<T> {
    fn deserialize<D: Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        Ok(T::deserialize(reader).map_or(Self::Invalid, Self::Present))
    }
}

impl<T> Field<T> {
    fn supplied(&self) -> bool {
        !matches!(self, Self::Missing)
    }

    fn optional<U>(
        self,
        validate: impl FnOnce(Self) -> Result<U, TicketValidationError>,
    ) -> Result<Option<U>, TicketValidationError> {
        self.supplied().then(|| validate(self)).transpose()
    }
}

impl Field<String> {
    fn text(&self) -> Option<&str> {
        match self {
            Self::Present(text) => Some(text),
            _ => None,
        }
    }

    fn value(self) -> Value {
        match self {
            Self::Present(text) => Value::String(text),
            _ => Value::Null,
        }
    }

    fn checked(
        self,
        validate: fn(&Value) -> Result<&str, TicketValidationError>,
    ) -> Result<String, TicketValidationError> {
        validate(&self.value()).map(str::to_owned)
    }
}

impl Field<f64> {
    fn integer(&self, field: &str, min: f64, max: f64) -> Result<u64, TicketValidationError> {
        let number = match self {
            Self::Present(n) => Some(*n),
            _ => None,
        };
        validate_integer(number, field, min, max).map(|n| n as u64)
    }
}

struct Record<T>(Result<T, TicketValidationError>);

impl<T> Default for Record<T> {
    fn default() -> Self {
        Self(ticket_invalid("Expected an object."))
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Record<T> {
    fn deserialize<D: Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        struct Object<'a, T>(&'a mut bool, std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Object<'_, T> {
            type Value = Record<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a ticket object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                *self.0 = true;
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                    .map(|fields| Record(Ok(fields)))
            }
        }
        let mut object = false;
        Ok(reader
            .deserialize_map(Object(&mut object, std::marker::PhantomData))
            .unwrap_or_else(|_| {
                if object {
                    Record(ticket_invalid("Unexpected ticket field."))
                } else {
                    Record::default()
                }
            }))
    }
}

fn unexpected(condition: bool) -> Result<(), TicketValidationError> {
    if condition {
        ticket_invalid("Unexpected ticket field.")
    } else {
        Ok(())
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct OwnerFields {
    kind: Field<String>,
    executor_id: Field<String>,
    chat_id: Field<String>,
    owner_key: Field<String>,
}

impl TryFrom<OwnerFields> for TicketOwner {
    type Error = TicketValidationError;
    fn try_from(raw: OwnerFields) -> Result<Self, Self::Error> {
        match raw.kind.text() {
            Some("executor") => {
                unexpected(raw.chat_id.supplied() || raw.owner_key.supplied())?;
                let Some(id) = raw
                    .executor_id
                    .text()
                    .filter(|id| crate::executors::is_remote_executor_id_text(id))
                else {
                    return ticket_invalid("Invalid executor identity.");
                };
                Ok(Self::Executor {
                    executor_id: id.into(),
                })
            }
            Some("chat") => {
                unexpected(raw.executor_id.supplied() || raw.owner_key.supplied())?;
                Ok(Self::Chat {
                    chat_id: ticket_chat_id(&raw.chat_id.value())?,
                })
            }
            Some("user") => {
                unexpected(raw.executor_id.supplied() || raw.chat_id.supplied())?;
                let key = raw.owner_key.value();
                let owner_key = ticket_string(&key, "ownerKey")?;
                if owner_key.is_empty() || owner_key.chars().count() > 256 {
                    return ticket_invalid("Invalid owner key.");
                }
                Ok(Self::User {
                    owner_key: owner_key.into(),
                })
            }
            _ => ticket_invalid("Invalid ticket owner."),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct InputFields {
    title: Field<String>,
    description: Field<String>,
    project: Field<String>,
    priority: Field<f64>,
    labels: Field<Vec<Field<String>>>,
    assignee: Field<Option<Record<OwnerFields>>>,
    parent_id: Field<Option<String>>,
    status: Field<String>,
}

fn priority(field: Field<f64>) -> Result<TicketPriority, TicketValidationError> {
    ticket_priority(&match field {
        Field::Present(n) => Value::from(n),
        _ => Value::Null,
    })
}

fn labels(field: Field<Vec<Field<String>>>) -> Result<Vec<String>, TicketValidationError> {
    ticket_labels(&match field {
        Field::Present(labels) => Value::Array(labels.into_iter().map(Field::value).collect()),
        _ => Value::Null,
    })
}

fn assignee(
    field: Field<Option<Record<OwnerFields>>>,
) -> Result<Option<TicketOwner>, TicketValidationError> {
    match field {
        Field::Present(None) => Ok(None),
        Field::Present(Some(record)) => record.0?.try_into().map(Some),
        _ => ticket_invalid("Expected an object."),
    }
}

fn parent(field: Field<Option<String>>) -> Result<Option<String>, TicketValidationError> {
    match field {
        Field::Present(None) => Ok(None),
        Field::Present(Some(id)) => Field::Present(id).checked(ticket_id).map(Some),
        _ => ticket_invalid("ticketId must have the form G-42."),
    }
}

impl TryFrom<InputFields> for TicketPatch {
    type Error = TicketValidationError;
    fn try_from(raw: InputFields) -> Result<Self, Self::Error> {
        let patch = Self {
            title: raw.title.optional(|v| v.checked(ticket_title))?,
            description: raw.description.optional(|v| v.checked(ticket_body))?,
            project: raw.project.optional(|v| v.checked(ticket_project))?,
            priority: raw.priority.optional(priority)?,
            labels: raw.labels.optional(labels)?,
            assignee: raw
                .assignee
                .optional(assignee)?
                .map_or(OptionalNullable::ABSENT, Into::into),
            parent_id: raw
                .parent_id
                .optional(parent)?
                .map_or(OptionalNullable::ABSENT, Into::into),
            status: raw.status.optional(|v| match ticket_status(&v.value())? {
                TicketStatus::Open => Ok(TicketPatchStatus::Open),
                TicketStatus::InProgress => Ok(TicketPatchStatus::InProgress),
                TicketStatus::InReview => Ok(TicketPatchStatus::InReview),
                TicketStatus::Closed => ticket_invalid("Use close to close a ticket."),
            })?,
        };
        if patch.title.is_none()
            && patch.description.is_none()
            && patch.project.is_none()
            && patch.priority.is_none()
            && patch.labels.is_none()
            && patch.assignee.is_absent()
            && patch.parent_id.is_absent()
            && patch.status.is_none()
        {
            return ticket_invalid("A ticket patch must not be empty.");
        }
        Ok(patch)
    }
}

fn record<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T, TicketValidationError> {
    crate::strict_json::decode::<Record<T>>(value)
        .map_err(|_| TicketValidationError::new("Expected an object."))?
        .0
}

pub fn parse_ticket_patch(value: &Value) -> Result<TicketPatch, TicketValidationError> {
    record::<InputFields>(value)?.try_into()
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct MutationFields {
    action: Field<String>,
    input: Field<Record<InputFields>>,
    ticket_id: Field<String>,
    expected_revision: Field<f64>,
    patch: Field<Record<InputFields>>,
    resolution: Field<String>,
    comment: Field<String>,
    body: Field<String>,
    comment_id: Field<String>,
    target_id: Field<String>,
    target_revision: Field<f64>,
    kind: Field<String>,
}

impl Field<Record<InputFields>> {
    fn fields(self) -> Result<InputFields, TicketValidationError> {
        match self {
            Self::Present(record) => record.0,
            _ => ticket_invalid("Expected an object."),
        }
    }
}
impl MutationFields {
    fn check_fields(&self, action: TicketAction) -> Result<(), TicketValidationError> {
        use TicketAction::*;
        unexpected(
            (self.input.supplied() && action != Create)
                || (self.ticket_id.supplied() && action == Create)
                || (self.expected_revision.supplied() && matches!(action, Create | Comment))
                || (self.patch.supplied() && action != Update)
                || ((self.resolution.supplied() || self.comment.supplied()) && action != Close)
                || (self.body.supplied() && !matches!(action, Comment | CommentEdit))
                || (self.comment_id.supplied() && !matches!(action, CommentEdit | CommentDelete))
                || ((self.target_id.supplied()
                    || self.target_revision.supplied()
                    || self.kind.supplied())
                    && !matches!(action, Link | Unlink)),
        )
    }

    fn validate<P>(
        self,
        project: impl FnOnce(Option<String>) -> Result<P, TicketValidationError>,
    ) -> Result<TicketMutationPayload<P>, TicketValidationError> {
        use TicketAction::*;
        let action = self.action.text().and_then(TicketAction::from_wire);
        if action == Some(Create) {
            self.check_fields(Create)?;
            let input = self.input.fields()?;
            unexpected(input.status.supplied())?;
            return Ok(TicketMutationPayload::Create {
                input: TicketCreateFields {
                    title: input.title.checked(ticket_title)?,
                    description: input
                        .description
                        .optional(|v| v.checked(ticket_body))?
                        .unwrap_or_default(),
                    priority: input
                        .priority
                        .optional(priority)?
                        .unwrap_or(TicketPriority::P2),
                    labels: input.labels.optional(labels)?.unwrap_or_default(),
                    assignee: input.assignee.optional(assignee)?.flatten(),
                    parent_id: input.parent_id.optional(parent)?.flatten(),
                    project: project(input.project.optional(|v| v.checked(ticket_project))?)?,
                },
            });
        }
        let id = ticket_id(&Value::from(self.ticket_id.text()))?.to_owned();
        if action == Some(Comment) {
            self.check_fields(Comment)?;
            return Ok(TicketMutationPayload::Comment {
                ticket_id: id,
                body: self.body.checked(ticket_comment_body)?,
            });
        }
        let expected_revision =
            self.expected_revision
                .integer("expectedRevision", 1.0, MAX_SAFE_TICKET_INTEGER)?;
        let Some(action) = action else {
            return ticket_invalid("Unknown ticket mutation.");
        };
        if matches!(action, List | Read | History) {
            return ticket_invalid("Unknown ticket mutation.");
        }
        self.check_fields(action)?;
        let target = TicketMutationTarget {
            ticket_id: id,
            expected_revision,
        };
        Ok(match action {
            Update => TicketMutationPayload::Update(UpdateTicketPayload {
                target,
                patch: self.patch.fields()?.try_into()?,
            }),
            Claim => TicketMutationPayload::Claim(target),
            Release => TicketMutationPayload::Release(target),
            Reopen => TicketMutationPayload::Reopen(target),
            Close => TicketMutationPayload::Close {
                target,
                resolution: self
                    .resolution
                    .optional(|v| ticket_resolution(&v.value()))?
                    .unwrap_or(TicketResolution::Done),
                comment: self.comment.optional(|v| v.checked(ticket_comment_body))?,
            },
            CommentEdit => TicketMutationPayload::CommentEdit {
                target,
                comment_id: validate_uuid(self.comment_id.text(), "commentId")?.into(),
                body: self.body.checked(ticket_comment_body)?,
            },
            CommentDelete => TicketMutationPayload::CommentDelete {
                target,
                comment_id: validate_uuid(self.comment_id.text(), "commentId")?.into(),
            },
            Link | Unlink => {
                let link = TicketLinkTarget {
                    target,
                    target_id: self.target_id.checked(ticket_id)?,
                    target_revision: self.target_revision.integer(
                        "targetRevision",
                        1.0,
                        MAX_SAFE_TICKET_INTEGER,
                    )?,
                    kind: ticket_link_kind(&self.kind.value())?,
                };
                if action == Link {
                    TicketMutationPayload::Link(link)
                } else {
                    TicketMutationPayload::Unlink(link)
                }
            }
            _ => return ticket_invalid("Unknown ticket mutation."),
        })
    }
}

impl TryFrom<MutationFields> for TicketMutationPayload {
    type Error = TicketValidationError;
    fn try_from(fields: MutationFields) -> Result<Self, Self::Error> {
        fields.validate(|project| match project {
            Some(project) => Ok(CreateProject { project }),
            None => ticket_invalid("project must be well-formed Unicode text."),
        })
    }
}

pub fn deserialize_ticket_mutation_payload<'de, D: Deserializer<'de>>(
    reader: D,
) -> Result<TicketMutationPayload, D::Error> {
    Record::<MutationFields>::deserialize(reader)?
        .0
        .and_then(TryInto::try_into)
        .map_err(serde::de::Error::custom)
}

pub fn parse_markup_ticket_mutation_payload(
    value: &Value,
) -> Result<MarkupTicketMutationPayload, TicketValidationError> {
    record::<MutationFields>(value)?.validate(|project| Ok(MarkupCreateProject { project }))
}

pub fn parse_ticket_mutation_payload(
    value: &Value,
) -> Result<TicketMutationPayload, TicketValidationError> {
    record::<MutationFields>(value)?.try_into()
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct EnvelopeFields {
    request_id: Field<String>,
    expected_store_id: Field<String>,
    from_chat_id: Field<String>,
    payload: Record<MutationFields>,
}

impl TryFrom<EnvelopeFields> for HttpTicketMutationRequest {
    type Error = TicketValidationError;
    fn try_from(raw: EnvelopeFields) -> Result<Self, Self::Error> {
        Ok(Self {
            request_id: validate_uuid(raw.request_id.text(), "requestId")?.into(),
            expected_store_id: validate_uuid(raw.expected_store_id.text(), "expectedStoreId")?
                .into(),
            from_chat_id: raw.from_chat_id.optional(|v| ticket_chat_id(&v.value()))?,
            payload: raw.payload.0?.try_into()?,
        })
    }
}

pub fn parse_http_ticket_mutation_request(
    value: &Value,
) -> Result<HttpTicketMutationRequest, TicketValidationError> {
    record::<EnvelopeFields>(value)?.try_into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ticket_envelopes_preserve_defaults_and_explicit_clears() {
        let request = json!({
            "requestId":"00000000-0000-4000-8000-000000000001",
            "expectedStoreId":"00000000-0000-4000-8000-000000000002",
            "payload":{"action":"create","input":{"title":" Title ","project":" Project ","labels":["z","a"],"assignee":{"kind":"user","ownerKey":"owner"}}}
        });
        let parsed = parse_http_ticket_mutation_request(&request).unwrap();
        assert_eq!(
            json!(parsed.payload),
            json!({"action":"create","input":{
                "title":"Title","project":"Project","description":"","labels":["a","z"],"priority":2,
                "assignee":{"kind":"user","ownerKey":"owner"},"parentId":null
            }})
        );
        let patch = parse_ticket_patch(&json!({"parentId":null})).unwrap();
        assert_eq!(json!(patch), json!({"parentId":null}));
        let patch = parse_ticket_patch(&json!({"assignee":null})).unwrap();
        assert_eq!(json!(patch), json!({"assignee":null}));
        let create = json!({"action":"create","input":{"title":"Title"}});
        assert!(parse_markup_ticket_mutation_payload(&create).is_ok());
        assert!(parse_ticket_mutation_payload(&create).is_err());
    }

    #[test]
    fn ticket_mutations_check_variant_keys_and_fields_in_order() {
        for (payload, message) in [
            (
                json!({"extra":null,"action":"claim"}),
                "Unexpected ticket field.",
            ),
            (
                json!({"action":"claim","body":null}),
                "ticketId must have the form G-42.",
            ),
            (
                json!({"action":"create","input":{"title":false,"priority":null}}),
                "title must be well-formed Unicode text.",
            ),
            (
                json!({"action":"create","input":{"project":"p","title":"t","assignee":{"kind":"user","ownerKey":"u","chatId":null}}}),
                "Unexpected ticket field.",
            ),
            (
                json!({"action":"claim","ticketId":"G-1","expectedRevision":1,"comment":null}),
                "Unexpected ticket field.",
            ),
            (
                json!({"action":"update","ticketId":"G-1","expectedRevision":1,"patch":{}}),
                "A ticket patch must not be empty.",
            ),
            (
                json!({"action":"close","ticketId":"G-1","expectedRevision":1,"resolution":null}),
                "Invalid ticket resolution.",
            ),
            (
                json!({"action":"update","ticketId":"G-1","expectedRevision":1,"patch":{"status":"closed"}}),
                "Use close to close a ticket.",
            ),
            (json!({"action":"create","input":[]}), "Expected an object."),
        ] {
            assert_eq!(
                parse_ticket_mutation_payload(&payload)
                    .unwrap_err()
                    .to_string(),
                message,
                "{payload}"
            );
        }
    }

    #[test]
    fn rejects_nested_nontext_without_copying_the_subtree() {
        let raw = format!(
            r#"{{"action":"create","input":{{"title":{}0{},"project":"p"}}}}"#,
            "[".repeat(1500),
            "]".repeat(1500)
        );
        let payload = garcon_js::json::Opaque::parse(&raw).unwrap();
        assert_eq!(
            parse_ticket_mutation_payload(payload.as_value())
                .unwrap_err()
                .to_string(),
            "title must be well-formed Unicode text."
        );
    }
}
