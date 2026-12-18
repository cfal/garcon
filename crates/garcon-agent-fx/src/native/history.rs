use std::error::Error;

use garcon_agents_acp::errors::{AcpRpcError, as_rpc_error};
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use serde_json::{Map, Value, json};

use crate::cli::clip;

use super::binding::history_reason;

pub(crate) const HISTORY_PAGE_METHOD: &str = "_fx/session/history";
pub(crate) const FX_PAGE_UPDATES: usize = 256;
const PAGE_KEYS: [&str; 4] = ["continues", "cursor", "damaged", "updates"];
const SPOOLED_PAGE_KEYS: [&str; 2] = ["continues", "updates"];
const MARKER_KEYS: [&str; 3] = ["_meta", "sessionId", "update"];
const RENAME_KEYS: [&str; 3] = ["sessionUpdate", "title", "toolCallId"];
const BUSY_MESSAGE: &str = "Session is busy";
const MISSING_MESSAGES: [&str; 3] = [
    "Session not found",
    "Invalid session ID",
    "Subagent child sessions cannot be resumed directly",
];
const DAMAGED_PREFIX: &str = "Session could not be loaded";

pub(crate) fn history_pages_meta() -> Map<String, Value> {
    Map::from_iter([("fx".to_owned(), json!({"historyPages": true}))])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FxHistoryCursor {
    pub offset: u64,
    pub seq: u64,
    pub part: u64,
    pub end: u64,
    pub end_seq: u64,
}

impl FxHistoryCursor {
    pub(crate) fn parse(value: &Value) -> Option<Self> {
        let Value::Object(fields) = value else {
            return None;
        };
        if fields.len() != 5 {
            return None;
        }
        let count = |key: &str| non_negative_integer(fields.get(key)?);
        let cursor = Self {
            offset: count("offset")?,
            seq: count("seq")?,
            part: count("part")?,
            end: count("end")?,
            end_seq: count("endSeq")?,
        };
        (cursor.seq > 0 && cursor.end_seq >= cursor.seq && cursor.end >= cursor.offset)
            .then_some(cursor)
    }

    pub(crate) fn to_value(self) -> Value {
        json!({
            "offset": self.offset,
            "seq": self.seq,
            "part": self.part,
            "end": self.end,
            "endSeq": self.end_seq,
        })
    }

    pub(crate) fn opens_older_page(self, next: Self) -> bool {
        self.end == next.end
            && self.end_seq == next.end_seq
            && (next.seq, next.part) < (self.seq, self.part)
    }
}

fn non_negative_integer(value: &Value) -> Option<u64> {
    let number = garcon_js::json::as_number(value)?;
    (garcon_js::is_safe_integer(number) && number >= 0.0).then_some(number as u64)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct FxHistoryPage {
    pub updates: Vec<Map<String, Value>>,
    pub cursor: Option<FxHistoryCursor>,
    pub continues: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FxNewestPage {
    pub page: FxHistoryPage,
    pub damaged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FxHistoryProblem {
    Unsupported(&'static str),
    Busy,
    Missing,
    Damaged(&'static str),
    Malformed(&'static str),
    Interrupted(String),
    Limit(&'static str),
    Refused(String),
}

impl FxHistoryProblem {
    fn describe(&self) -> (&str, &'static str, bool) {
        match self {
            Self::Unsupported(_) => (
                "Vercel fx cannot page this session's history in a form Garcon can verify.",
                "paging-unsupported",
                false,
            ),
            Self::Busy => (
                "This fx session is open in another fx process. Close it there and load again.",
                "busy",
                true,
            ),
            Self::Missing => (
                "This chat's fx session is no longer saved on this executor.",
                "missing",
                false,
            ),
            Self::Damaged(_) => (
                "This fx session's saved history is damaged and cannot be loaded cleanly.",
                "damaged",
                false,
            ),
            Self::Malformed(_) => (
                "Vercel fx sent a history page that Garcon could not verify.",
                "invalid-page",
                false,
            ),
            Self::Interrupted(_) => (
                "Loading this fx session's history was interrupted.",
                "interrupted",
                true,
            ),
            Self::Limit(_) => (
                "This fx session's history is too large to load safely.",
                "limit",
                false,
            ),
            Self::Refused(_) => (
                "Vercel fx refused to load this session's history.",
                "refused",
                false,
            ),
        }
    }
}

impl From<FxHistoryProblem> for Box<dyn Error> {
    fn from(problem: FxHistoryProblem) -> Self {
        let (message, reason, retryable) = problem.describe();
        let mut details = history_reason(reason);
        match &problem {
            FxHistoryProblem::Busy => {
                return AgentIntegrationError::new(
                    AgentIntegrationErrorCode::SESSION_BUSY,
                    message,
                    retryable,
                    Some(details),
                )
                .into();
            }
            FxHistoryProblem::Refused(detail) | FxHistoryProblem::Interrupted(detail) => {
                if !detail.is_empty() {
                    details.insert(
                        "nativeHistoryDetail".to_owned(),
                        Value::String(detail.clone()),
                    );
                }
            }
            FxHistoryProblem::Damaged(where_) | FxHistoryProblem::Limit(where_) => {
                details.insert(
                    "nativeHistoryStage".to_owned(),
                    Value::String((*where_).to_owned()),
                );
            }
            FxHistoryProblem::Unsupported(_)
            | FxHistoryProblem::Missing
            | FxHistoryProblem::Malformed(_) => {}
        }
        AgentIntegrationError::new(
            AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE,
            message,
            retryable,
            Some(details),
        )
        .into()
    }
}

pub(crate) fn load_problem(error: Box<dyn Error>) -> Box<dyn Error> {
    match as_rpc_error(error.as_ref()) {
        Some(rpc) => load_refusal(rpc).into(),
        None => error,
    }
}

pub(crate) fn page_problem(error: Box<dyn Error>) -> Box<dyn Error> {
    match as_rpc_error(error.as_ref()) {
        Some(rpc) => page_refusal(rpc).into(),
        None => error,
    }
}

fn load_refusal(rpc: &AcpRpcError) -> FxHistoryProblem {
    let message = rpc.message.as_str();
    if rpc.has_code(-32603.0) && message == BUSY_MESSAGE {
        return FxHistoryProblem::Busy;
    }
    if MISSING_MESSAGES.contains(&message) {
        return FxHistoryProblem::Missing;
    }
    match message.strip_prefix(DAMAGED_PREFIX) {
        Some(detail) if detail.starts_with(": ") => FxHistoryProblem::Interrupted(clip(message)),
        Some(detail) if detail.is_empty() || detail.starts_with(" (InvalidSessionFormat):") => {
            FxHistoryProblem::Damaged("session")
        }
        _ => FxHistoryProblem::Refused(clip(message)),
    }
}

fn page_refusal(rpc: &AcpRpcError) -> FxHistoryProblem {
    let message = rpc.message.as_str();
    if rpc.has_code(-32601.0) {
        FxHistoryProblem::Unsupported("method")
    } else if message == "Session has no history pages" {
        FxHistoryProblem::Unsupported("session")
    } else if message == "Invalid history request" {
        FxHistoryProblem::Unsupported("cursor")
    } else {
        FxHistoryProblem::Interrupted(clip(message).to_owned())
    }
}

pub(crate) fn decode_newest_page(
    notifications: Vec<Map<String, Value>>,
    load_result: &Value,
    session_id: &str,
) -> Result<FxNewestPage, FxHistoryProblem> {
    let mut split = None;
    for (index, params) in notifications.iter().enumerate() {
        let marked = params
            .get("_meta")
            .and_then(|meta| meta.get("fx"))
            .and_then(Value::as_object)
            .is_some_and(|fx| fx.contains_key("historyNewestEnd"));
        if marked {
            if split.is_some() {
                return Err(FxHistoryProblem::Malformed("marker-count"));
            }
            if params.get("sessionId").and_then(Value::as_str) != Some(session_id) {
                return Err(FxHistoryProblem::Malformed("marker-session"));
            }
            split = Some(index);
        }
    }
    let split = split.ok_or(FxHistoryProblem::Unsupported("paging"))?;
    let marker = &notifications[split];
    if !has_exact_keys(marker, &MARKER_KEYS)
        || marker.get("_meta") != Some(&json!({"fx": {"historyNewestEnd": true}}))
        || marker.get("update") != Some(&json!({"sessionUpdate": "session_info_update"}))
    {
        return Err(FxHistoryProblem::Malformed("marker"));
    }
    let mut updates = Vec::with_capacity(split.min(FX_PAGE_UPDATES));
    for (index, params) in notifications.into_iter().enumerate() {
        if index < split {
            let params = validated_update(Value::Object(params), session_id)?;
            if params["update"]["sessionUpdate"] == "notice" {
                continue;
            }
            if updates.len() == FX_PAGE_UPDATES {
                return Err(FxHistoryProblem::Limit("page-updates"));
            }
            updates.push(params);
        } else if index > split
            && let Some((call, title)) = rename(&params, session_id)?
        {
            retitle(&mut updates, &call, &title);
        }
    }
    let meta = match load_result {
        Value::Object(fields) => match fields.get("_meta") {
            None | Some(Value::Null) => None,
            Some(Value::Object(meta)) => match meta.get("fx") {
                None | Some(Value::Null) => None,
                Some(Value::Object(fx)) => Some(fx),
                Some(_) => return Err(FxHistoryProblem::Malformed("meta-fx")),
            },
            Some(_) => return Err(FxHistoryProblem::Malformed("meta")),
        },
        _ => return Err(FxHistoryProblem::Malformed("load-result")),
    };
    let damaged = match meta.and_then(|fields| fields.get("historyDamaged")) {
        None | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(_) => return Err(FxHistoryProblem::Malformed("damaged-flag")),
    };
    let cursor = match meta.and_then(|fields| fields.get("historyCursor")) {
        None | Some(Value::Null) => None,
        Some(value) => {
            Some(FxHistoryCursor::parse(value).ok_or(FxHistoryProblem::Malformed("cursor"))?)
        }
    };
    if updates.is_empty() && cursor.is_some() {
        return Err(FxHistoryProblem::Malformed("empty-page"));
    }
    Ok(FxNewestPage {
        page: FxHistoryPage {
            updates,
            cursor,
            continues: false,
        },
        damaged,
    })
}

pub(crate) fn decode_older_page(
    result: Value,
    session_id: &str,
    above: FxHistoryCursor,
) -> Result<FxHistoryPage, FxHistoryProblem> {
    let Value::Object(mut fields) = result else {
        return Err(FxHistoryProblem::Malformed("page"));
    };
    if !has_exact_keys(&fields, &PAGE_KEYS) {
        return Err(FxHistoryProblem::Malformed("page"));
    }
    match fields.get("damaged") {
        Some(Value::Bool(true)) => return Err(FxHistoryProblem::Damaged("page")),
        Some(Value::Bool(false)) => {}
        _ => return Err(FxHistoryProblem::Malformed("damaged-flag")),
    }
    let continues = match fields.get("continues") {
        Some(Value::Bool(continues)) => *continues,
        _ => return Err(FxHistoryProblem::Malformed("continues-flag")),
    };
    let updates = decode_updates(fields.remove("updates"), session_id, "updates")?;
    let cursor = match fields.remove("cursor") {
        None | Some(Value::Null) => None,
        Some(value) => {
            Some(FxHistoryCursor::parse(&value).ok_or(FxHistoryProblem::Malformed("cursor"))?)
        }
    };
    if cursor.is_some_and(|next| !above.opens_older_page(next)) {
        return Err(FxHistoryProblem::Malformed("cursor-progress"));
    }
    if updates.is_empty() && (cursor.is_some() || continues || above.part > 0) {
        return Err(FxHistoryProblem::Malformed("empty-page"));
    }
    validated_page(updates, cursor, continues)
}

pub(crate) fn decode_spooled_page(
    value: Value,
    session_id: &str,
) -> Result<FxHistoryPage, FxHistoryProblem> {
    let Value::Object(mut fields) = value else {
        return Err(FxHistoryProblem::Malformed("spool"));
    };
    if !has_exact_keys(&fields, &SPOOLED_PAGE_KEYS) {
        return Err(FxHistoryProblem::Malformed("spool"));
    }
    let continues = match fields.get("continues") {
        Some(Value::Bool(continues)) => *continues,
        _ => return Err(FxHistoryProblem::Malformed("spool-continuation")),
    };
    let updates = decode_updates(fields.remove("updates"), session_id, "spool-updates")?;
    validated_page(updates, None, continues)
}

fn has_exact_keys(fields: &Map<String, Value>, keys: &[&str]) -> bool {
    fields.len() == keys.len() && keys.iter().all(|key| fields.contains_key(*key))
}

fn decode_updates(
    items: Option<Value>,
    session_id: &str,
    malformed: &'static str,
) -> Result<Vec<Map<String, Value>>, FxHistoryProblem> {
    let Some(Value::Array(items)) = items else {
        return Err(FxHistoryProblem::Malformed(malformed));
    };
    if items.len() > FX_PAGE_UPDATES {
        return Err(FxHistoryProblem::Limit("page-updates"));
    }
    items
        .into_iter()
        .map(|item| validated_update(item, session_id))
        .collect()
}

fn validated_page(
    updates: Vec<Map<String, Value>>,
    cursor: Option<FxHistoryCursor>,
    continues: bool,
) -> Result<FxHistoryPage, FxHistoryProblem> {
    if continues
        && updates
            .last()
            .is_none_or(|params| !carries_message_id(params))
    {
        return Err(FxHistoryProblem::Malformed("continuation"));
    }
    Ok(FxHistoryPage {
        updates,
        cursor,
        continues,
    })
}

fn carries_message_id(params: &Map<String, Value>) -> bool {
    params
        .get("update")
        .and_then(Value::as_object)
        .is_some_and(|update| {
            update.get("sessionUpdate").and_then(Value::as_str) == Some("user_message_chunk")
                && update
                    .get("messageId")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.is_empty())
        })
}

fn validated_update(item: Value, session_id: &str) -> Result<Map<String, Value>, FxHistoryProblem> {
    let Value::Object(params) = item else {
        return Err(FxHistoryProblem::Malformed("update"));
    };
    let session = params.get("sessionId").and_then(Value::as_str) == Some(session_id);
    let shaped = params
        .get("update")
        .and_then(|update| update.get("sessionUpdate"))
        .and_then(Value::as_str)
        .is_some();
    (session && shaped)
        .then_some(params)
        .ok_or(FxHistoryProblem::Malformed("update"))
}

fn rename(
    params: &Map<String, Value>,
    session_id: &str,
) -> Result<Option<(String, String)>, FxHistoryProblem> {
    if params.get("sessionId").and_then(Value::as_str) != Some(session_id) {
        return Ok(None);
    }
    let Some(Value::Object(update)) = params.get("update") else {
        return Ok(None);
    };
    let is_rename = has_exact_keys(update, &RENAME_KEYS)
        && update.get("sessionUpdate").and_then(Value::as_str) == Some("tool_call_update");
    if !is_rename {
        return Ok(None);
    }
    match (
        update.get("toolCallId").and_then(Value::as_str),
        update.get("title").and_then(Value::as_str),
    ) {
        (Some(call), Some(title)) => Ok(Some((call.to_owned(), title.to_owned()))),
        _ => Err(FxHistoryProblem::Malformed("rename")),
    }
}

fn retitle(updates: &mut [Map<String, Value>], call: &str, title: &str) {
    for params in updates {
        let Some(Value::Object(update)) = params.get_mut("update") else {
            continue;
        };
        let target = update.get("sessionUpdate").and_then(Value::as_str) == Some("tool_call")
            && update.get("toolCallId").and_then(Value::as_str) == Some(call);
        if target {
            update.insert("title".to_owned(), Value::String(title.to_owned()));
            return;
        }
    }
}

#[cfg(test)]
pub(super) mod tests {

    use super::*;

    const SESSION: &str = "ZD7QdNFMq8P7";

    pub(in crate::native) fn history_reason_of<'a>(
        error: &'a (dyn Error + 'static),
    ) -> Option<&'a str> {
        error
            .downcast_ref::<AgentIntegrationError>()?
            .details
            .as_ref()?
            .get("nativeHistoryReason")?
            .as_str()
    }

    fn update(session_update: &str, fields: &[(&str, Value)]) -> Map<String, Value> {
        let mut params = Map::from_iter([
            ("sessionId".to_owned(), SESSION.to_owned().into()),
            (
                "update".to_owned(),
                Value::Object(Map::from_iter([(
                    "sessionUpdate".to_owned(),
                    session_update.to_owned().into(),
                )])),
            ),
        ]);
        let Value::Object(update) = &mut params["update"] else {
            unreachable!("built above");
        };
        for (key, value) in fields {
            update.insert((*key).to_owned(), value.clone());
        }
        params
    }

    fn user(id: &str, text: &str) -> Map<String, Value> {
        update(
            "user_message_chunk",
            &[
                ("messageId", id.into()),
                ("content", json!({"type": "text", "text": text})),
            ],
        )
    }

    fn marker() -> Map<String, Value> {
        Map::from_iter([
            ("sessionId".to_owned(), SESSION.to_owned().into()),
            (
                "update".to_owned(),
                json!({"sessionUpdate": "session_info_update"}),
            ),
            (
                "_meta".to_owned(),
                json!({"fx": {"historyNewestEnd": true}}),
            ),
        ])
    }

    fn cursor(seq: u64, part: u64) -> FxHistoryCursor {
        FxHistoryCursor {
            offset: seq * 100,
            seq,
            part,
            end: 9_000,
            end_seq: 90,
        }
    }

    fn page(
        updates: Vec<Map<String, Value>>,
        next: Option<FxHistoryCursor>,
        damaged: bool,
        continues: bool,
    ) -> Value {
        json!({
            "updates": updates,
            "cursor": next.map(FxHistoryCursor::to_value),
            "damaged": damaged,
            "continues": continues,
        })
    }

    fn stage<'a>(error: &'a (dyn Error + 'static)) -> Option<&'a str> {
        error
            .downcast_ref::<AgentIntegrationError>()?
            .details
            .as_ref()?
            .get("nativeHistoryStage")?
            .as_str()
    }

    #[test]
    fn reads_only_the_five_field_cursor_fx_writes() {
        let parsed = FxHistoryCursor::parse(
            &json!({"offset": 400, "seq": 4, "part": 12, "end": 9000, "endSeq": 90}),
        );
        assert_eq!(parsed, Some(cursor(4, 12)));
        assert_eq!(parsed.unwrap().to_value()["endSeq"], 90);
        assert_eq!(
            FxHistoryCursor::parse(
                &json!({"offset": 0, "seq": 1, "part": 3, "end": 9000, "endSeq": 90})
            ),
            Some(FxHistoryCursor {
                offset: 0,
                seq: 1,
                part: 3,
                end: 9_000,
                end_seq: 90
            })
        );
        for value in [
            json!({"offset": 400, "seq": 4, "part": 0, "end": 9000}),
            json!({"offset": 400, "seq": 4, "part": 0, "end": 9000, "endSeq": 90, "extra": 1}),
            json!({"offset": 400, "seq": 0, "part": 0, "end": 9000, "endSeq": 90}),
            json!({"offset": 400, "seq": 4, "part": 0, "end": 9000, "endSeq": 3}),
            json!({"offset": 9500, "seq": 4, "part": 0, "end": 9000, "endSeq": 90}),
            json!({"offset": -1, "seq": 4, "part": 0, "end": 9000, "endSeq": 90}),
            json!({"offset": 400, "seq": 4.5, "part": 0, "end": 9000, "endSeq": 90}),
            json!({"offset": 400, "seq": "4", "part": 0, "end": 9000, "endSeq": 90}),
            json!([400, 4, 0, 9000, 90]),
            Value::Null,
        ] {
            assert!(FxHistoryCursor::parse(&value).is_none(), "{value}");
        }
    }

    #[test]
    fn a_cursor_only_opens_a_page_strictly_farther_up_the_same_log() {
        let top = FxHistoryCursor {
            offset: 0,
            seq: 1,
            part: 0,
            end: 9_000,
            end_seq: 90,
        };
        assert!(cursor(40, 0).opens_older_page(cursor(12, 30)));
        assert!(cursor(12, 300).opens_older_page(cursor(12, 44)));
        assert!(cursor(12, 0).opens_older_page(top));
        assert!(!cursor(40, 0).opens_older_page(cursor(40, 0)));
        assert!(!cursor(40, 0).opens_older_page(cursor(40, 10)));
        assert!(!cursor(12, 44).opens_older_page(cursor(12, 300)));
        assert!(!cursor(12, 30).opens_older_page(cursor(40, 0)));
        let moved = FxHistoryCursor {
            end: 9_900,
            ..cursor(4, 0)
        };
        assert!(!cursor(40, 0).opens_older_page(moved));
        let appended = FxHistoryCursor {
            end_seq: 91,
            ..cursor(4, 0)
        };
        assert!(!cursor(40, 0).opens_older_page(appended));
    }

    #[test]
    fn takes_the_updates_before_the_single_marker_as_the_newest_page() {
        let newest = decode_newest_page(
            vec![user("m1", "first"), user("m2", "second"), marker()],
            &json!({"_meta": {"fx": {"historyCursor": cursor(7, 0).to_value()}}}),
            SESSION,
        )
        .unwrap();
        assert!(!newest.damaged);
        assert_eq!(newest.page.cursor, Some(cursor(7, 0)));
        assert!(!newest.page.continues);
        assert_eq!(
            newest
                .page
                .updates
                .iter()
                .map(|params| params["update"]["content"]["text"].as_str())
                .collect::<Vec<_>>(),
            [Some("first"), Some("second")]
        );
        assert_eq!(
            decode_newest_page(vec![marker()], &json!({}), SESSION).unwrap(),
            FxNewestPage {
                page: FxHistoryPage::default(),
                damaged: false
            }
        );
    }

    #[test]
    fn conversion_notices_do_not_consume_newest_page_capacity_or_enter_replay() {
        let mut notifications = vec![update("notice", &[("severity", "info".into())])];
        notifications.extend((0..FX_PAGE_UPDATES).map(|_| user("id", "synthetic")));
        notifications.push(marker());
        let page = decode_newest_page(notifications, &json!({}), SESSION)
            .unwrap()
            .page;
        assert_eq!(page.updates.len(), FX_PAGE_UPDATES);
        assert!(
            page.updates
                .iter()
                .all(|params| params["update"]["sessionUpdate"] == "user_message_chunk")
        );
    }

    #[test]
    fn a_missing_or_duplicated_marker_is_never_read_as_an_empty_history() {
        let error = decode_newest_page(vec![], &json!({}), SESSION).unwrap_err();
        assert_eq!(error, FxHistoryProblem::Unsupported("paging"));
        let error = decode_newest_page(
            vec![user("m1", "whole replay without pages")],
            &json!({}),
            SESSION,
        )
        .unwrap_err();
        assert_eq!(error, FxHistoryProblem::Unsupported("paging"));
        let error = decode_newest_page(
            vec![marker(), user("m1", "late"), marker()],
            &json!({}),
            SESSION,
        )
        .unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("marker-count"));
        let foreign = Map::from_iter([
            ("sessionId".to_owned(), "other-session".to_owned().into()),
            (
                "update".to_owned(),
                json!({"sessionUpdate": "session_info_update"}),
            ),
            (
                "_meta".to_owned(),
                json!({"fx": {"historyNewestEnd": true}}),
            ),
        ]);
        let error = decode_newest_page(vec![foreign], &json!({}), SESSION).unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("marker-session"));
        let mut extra_meta = marker();
        extra_meta["_meta"]["other"] = Value::Bool(true);
        let error = decode_newest_page(vec![extra_meta], &json!({}), SESSION).unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("marker"));
        let mut extra_update = marker();
        extra_update["update"]["title"] = Value::String("not a marker".to_owned());
        let error = decode_newest_page(vec![extra_update], &json!({}), SESSION).unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("marker"));
    }

    #[test]
    fn every_history_update_must_belong_to_the_bound_session_and_be_shaped() {
        let mut foreign = user("m1", "elsewhere");
        foreign.insert("sessionId".to_owned(), "other-session".to_owned().into());
        let error =
            decode_newest_page(vec![foreign.clone(), marker()], &json!({}), SESSION).unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("update"));
        let shapeless = Map::from_iter([("sessionId".to_owned(), SESSION.to_owned().into())]);
        let error = decode_newest_page(vec![shapeless, marker()], &json!({}), SESSION).unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("update"));
        let error = decode_older_page(
            page(vec![foreign], None, false, false),
            SESSION,
            cursor(9, 0),
        )
        .unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("update"));
    }

    #[test]
    fn applies_only_strict_title_renames_after_the_marker_and_ignores_other_live_traffic() {
        let call = update(
            "tool_call",
            &[("toolCallId", "call-1".into()), ("title", "Reading".into())],
        );
        let newest = decode_newest_page(
            vec![
                user("m1", "first"),
                call,
                marker(),
                update(
                    "tool_call_update",
                    &[
                        ("toolCallId", "call-1".into()),
                        ("title", "Reading notes.md".into()),
                    ],
                ),
                update(
                    "tool_call_update",
                    &[
                        ("toolCallId", "call-1".into()),
                        ("title", "late live title".into()),
                        ("status", "completed".into()),
                    ],
                ),
                update(
                    "tool_call_update",
                    &[
                        ("toolCallId", "call-unknown".into()),
                        ("title", "orphan".into()),
                    ],
                ),
                update(
                    "agent_message_chunk",
                    &[
                        ("messageId", "live".into()),
                        ("content", json!({"type": "text", "text": "notice"})),
                    ],
                ),
                update("session_info_update", &[("title", "prompt 0".into())]),
            ],
            &json!({}),
            SESSION,
        )
        .unwrap();
        assert_eq!(newest.page.updates.len(), 2);
        assert_eq!(
            newest.page.updates[1]["update"]["title"],
            "Reading notes.md"
        );
        assert_eq!(
            newest.page.updates[1]["update"].as_object().unwrap().len(),
            3
        );
    }

    #[test]
    fn rejects_an_empty_newest_page_with_a_cursor() {
        let result = json!({"_meta": {"fx": {"historyCursor": cursor(4, 0).to_value()}}});
        assert!(matches!(
            decode_newest_page(vec![marker()], &result, SESSION),
            Err(FxHistoryProblem::Malformed("empty-page"))
        ));
    }

    #[test]
    fn reports_damage_in_the_load_reply_instead_of_a_partial_page() {
        let error = decode_newest_page(
            vec![user("m1", "newest"), marker()],
            &json!({"_meta": {"fx": {"historyDamaged": true, "historyCursor": cursor(4, 0).to_value()}}}),
            SESSION,
        )
        .unwrap();
        assert!(error.damaged);
        assert_eq!(error.page.updates.len(), 1);
        let error = decode_newest_page(
            vec![marker()],
            &json!({"_meta": {"fx": {"historyDamaged": "yes"}}}),
            SESSION,
        )
        .unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("damaged-flag"));
        let error = decode_newest_page(
            vec![marker()],
            &json!({"_meta": {"fx": {"historyCursor": {"offset": 1}}}}),
            SESSION,
        )
        .unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("cursor"));
        let error = decode_newest_page(vec![marker()], &json!({"_meta": []}), SESSION).unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("meta"));
        let error =
            decode_newest_page(vec![marker()], &json!({"_meta": {"fx": []}}), SESSION).unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("meta-fx"));
        let error = decode_newest_page(vec![marker()], &json!([]), SESSION).unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("load-result"));
    }

    #[test]
    fn decodes_an_older_page_in_wire_order_and_follows_only_a_cursor_that_moves_up() {
        let older = decode_older_page(
            page(
                vec![user("a", "older"), user("b", "newer")],
                Some(cursor(3, 0)),
                false,
                false,
            ),
            SESSION,
            cursor(9, 0),
        )
        .unwrap();
        assert_eq!(older.cursor, Some(cursor(3, 0)));
        assert!(!older.continues);
        assert_eq!(older.updates[0]["update"]["messageId"], "a");
        assert_eq!(older.updates[1]["update"]["messageId"], "b");
        assert_eq!(
            decode_older_page(
                page(vec![user("a", "oldest")], None, false, false),
                SESSION,
                cursor(3, 0)
            )
            .unwrap()
            .cursor,
            None
        );
        let error = decode_older_page(
            page(vec![user("a", "stuck")], Some(cursor(9, 0)), false, false),
            SESSION,
            cursor(9, 0),
        )
        .unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("cursor-progress"));
        let error = decode_older_page(
            page(
                vec![user("a", "other log")],
                Some(FxHistoryCursor {
                    end: 9_900,
                    ..cursor(3, 0)
                }),
                false,
                false,
            ),
            SESSION,
            cursor(9, 0),
        )
        .unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("cursor-progress"));
    }

    #[test]
    fn only_the_top_of_a_complete_region_can_be_an_empty_older_page() {
        assert_eq!(
            decode_older_page(page(vec![], None, false, false), SESSION, cursor(9, 0)).unwrap(),
            FxHistoryPage::default()
        );
        for (above, next, continues) in [
            (cursor(9, 1), None, false),
            (cursor(9, 0), Some(cursor(8, 0)), false),
            (cursor(9, 0), None, true),
        ] {
            assert_eq!(
                decode_older_page(page(vec![], next, false, continues), SESSION, above)
                    .unwrap_err(),
                FxHistoryProblem::Malformed("empty-page")
            );
        }
    }

    #[test]
    fn a_damaged_older_page_is_a_failure_even_inside_a_successful_reply() {
        let error =
            decode_older_page(page(vec![], None, true, false), SESSION, cursor(9, 0)).unwrap_err();
        assert_eq!(error, FxHistoryProblem::Damaged("page"));
        let error: Box<dyn Error> = error.into();
        assert_eq!(stage(error.as_ref()), Some("page"));
        let error = decode_older_page(
            json!({"updates": [], "cursor": null, "damaged": "no", "continues": false}),
            SESSION,
            cursor(9, 0),
        )
        .unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("damaged-flag"));
        let error = decode_older_page(
            json!({"updates": [], "cursor": null, "damaged": false}),
            SESSION,
            cursor(9, 0),
        )
        .unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("page"));
        let error = decode_older_page(json!({"updates": [], "cursor": null, "damaged": false, "continues": false, "extra": 1}), SESSION, cursor(9, 0)).unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("page"));
        let error = decode_older_page(Value::Null, SESSION, cursor(9, 0)).unwrap_err();
        assert_eq!(error, FxHistoryProblem::Malformed("page"));
    }

    #[test]
    fn a_cut_message_ends_its_older_page_under_a_message_id() {
        let continues = decode_older_page(
            page(vec![user("a", "cut")], Some(cursor(5, 0)), false, true),
            SESSION,
            cursor(9, 0),
        )
        .unwrap();
        assert!(continues.continues);
        assert_eq!(
            decode_older_page(
                page(
                    vec![update(
                        "tool_call_update",
                        &[
                            ("toolCallId", "call-1".into()),
                            ("status", "completed".into())
                        ]
                    )],
                    Some(cursor(5, 0)),
                    false,
                    true
                ),
                SESSION,
                cursor(9, 0),
            )
            .unwrap_err(),
            FxHistoryProblem::Malformed("continuation")
        );
        assert_eq!(
            decode_older_page(
                page(vec![], Some(cursor(5, 0)), false, true),
                SESSION,
                cursor(9, 0)
            )
            .unwrap_err(),
            FxHistoryProblem::Malformed("empty-page")
        );
        assert!(carries_message_id(&user("a", "text")));
        assert!(!carries_message_id(&update(
            "tool_call_update",
            &[("toolCallId", "call-1".into())]
        )));
    }

    #[test]
    fn only_a_trailing_user_chunk_can_continue_an_old_or_spooled_page() {
        let positive = user("a", "cut");
        assert!(carries_message_id(&positive));
        let spooled =
            decode_spooled_page(json!({"updates": [positive], "continues": true}), SESSION)
                .unwrap();
        assert!(spooled.continues);
        for kind in ["agent_message_chunk", "agent_thought_chunk"] {
            let trailing = update(kind, &[("messageId", "assistant-1".into())]);
            assert!(!carries_message_id(&trailing));
            let error = decode_older_page(
                page(vec![trailing.clone()], Some(cursor(5, 0)), false, true),
                SESSION,
                cursor(9, 0),
            )
            .unwrap_err();
            assert_eq!(error, FxHistoryProblem::Malformed("continuation"));
            let error =
                decode_spooled_page(json!({"updates": [trailing], "continues": true}), SESSION)
                    .unwrap_err();
            assert_eq!(error, FxHistoryProblem::Malformed("continuation"));
        }
    }

    #[test]
    fn classifies_the_load_refusals_fx_answers() {
        let busy = AcpRpcError::new(
            Some(&json!("Session is busy")),
            Some(json!(-32603.0)),
            Some(json!({"_meta": {"fx": {"holderPid": 4242}}})),
        );
        assert_eq!(load_refusal(&busy), FxHistoryProblem::Busy);
        let error: Box<dyn Error> = load_refusal(&busy).into();
        let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
        assert_eq!(error.code, AgentIntegrationErrorCode::SESSION_BUSY);
        assert!(error.retryable);
        assert_eq!(history_reason_of(error), Some("busy"));
        for message in [
            "Session not found",
            "Invalid session ID",
            "Subagent child sessions cannot be resumed directly",
        ] {
            assert_eq!(
                load_refusal(&AcpRpcError::new(
                    Some(&json!(message)),
                    Some(json!(-32602.0)),
                    None
                )),
                FxHistoryProblem::Missing
            );
        }
        for fault in [
            "permission denied",
            "the disk is read-only",
            "the disk is full",
            "a file-size limit was reached",
        ] {
            let message = format!("Session could not be loaded: {fault}");
            let error: Box<dyn Error> = load_refusal(&AcpRpcError::new(
                Some(&json!(message)),
                Some(json!(-32603.0)),
                None,
            ))
            .into();
            assert_eq!(history_reason_of(error.as_ref()), Some("interrupted"));
            let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
            assert!(error.retryable);
            assert_eq!(
                error.details.as_ref().unwrap()["nativeHistoryDetail"],
                message
            );
        }
        assert_eq!(
            load_refusal(&AcpRpcError::new(
                Some(&json!(
                    "Session could not be loaded (InvalidSessionFormat): conversion failed"
                )),
                Some(json!(-32603.0)),
                None
            )),
            FxHistoryProblem::Damaged("session")
        );
        let refused = load_refusal(&AcpRpcError::new(
            Some(&json!(
                "This session's custom connection changed in ~/.fx/settings.json"
            )),
            Some(json!(-32600.0)),
            None,
        ));
        assert_eq!(
            refused,
            FxHistoryProblem::Refused(
                "This session's custom connection changed in ~/.fx/settings.json".to_owned()
            )
        );
        let error: Box<dyn Error> = refused.into();
        assert_eq!(history_reason_of(error.as_ref()), Some("refused"));
        assert!(
            !error
                .downcast_ref::<AgentIntegrationError>()
                .unwrap()
                .retryable
        );
        let plain: Box<dyn Error> = "ACP transport closed".into();
        assert!(
            load_problem(plain)
                .downcast_ref::<AgentIntegrationError>()
                .is_none()
        );
    }

    #[test]
    fn classifies_the_page_refusals_fx_answers() {
        let page = |message: &str, code: f64| {
            page_refusal(&AcpRpcError::new(
                Some(&json!(message)),
                Some(json!(code)),
                None,
            ))
        };
        assert_eq!(
            page("Method not found", -32601.0),
            FxHistoryProblem::Unsupported("method")
        );
        assert_eq!(
            page("Session has no history pages", -32602.0),
            FxHistoryProblem::Unsupported("session")
        );
        assert_eq!(
            page("Invalid history request", -32602.0),
            FxHistoryProblem::Unsupported("cursor")
        );
        assert_eq!(
            page("Session is not loaded", -32602.0),
            FxHistoryProblem::Interrupted("Session is not loaded".to_owned())
        );
        let error = page_problem(page("Session is not loaded", -32602.0).into());
        assert_eq!(history_reason_of(error.as_ref()), Some("interrupted"));
        assert!(
            error
                .downcast_ref::<AgentIntegrationError>()
                .unwrap()
                .retryable
        );
    }

    #[test]
    fn every_problem_maps_to_a_typed_unavailable_failure_with_a_stable_reason() {
        let busy: Box<dyn Error> = FxHistoryProblem::Busy.into();
        assert_eq!(history_reason_of(busy.as_ref()), Some("busy"));
        for (problem, reason) in [
            (
                FxHistoryProblem::Unsupported("method"),
                "paging-unsupported",
            ),
            (FxHistoryProblem::Missing, "missing"),
            (FxHistoryProblem::Damaged("session"), "damaged"),
            (FxHistoryProblem::Malformed("update"), "invalid-page"),
            (
                FxHistoryProblem::Interrupted("closed".to_owned()),
                "interrupted",
            ),
            (FxHistoryProblem::Limit("pages"), "limit"),
            (FxHistoryProblem::Refused("nope".to_owned()), "refused"),
        ] {
            let error: Box<dyn Error> = problem.clone().into();
            let typed = error.downcast_ref::<AgentIntegrationError>().unwrap();
            assert_eq!(
                typed.code,
                AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE,
                "{problem:?}"
            );
            assert_eq!(history_reason_of(error.as_ref()), Some(reason));
            assert_eq!(typed.message, problem.describe().0);
        }
    }

    #[test]
    fn asks_for_pages_with_the_meta_upstream_documents() {
        assert_eq!(
            history_pages_meta(),
            json!({"fx": {"historyPages": true}})
                .as_object()
                .cloned()
                .unwrap()
        );
        assert_eq!(HISTORY_PAGE_METHOD, "_fx/session/history");
    }
}
