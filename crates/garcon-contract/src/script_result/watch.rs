use crate::{
    garcon_command_results::is_command_uuid,
    script::{MAX_TURNS, ScriptReturn, ScriptValue},
};

use super::{
    CLOSE, MAX_ENVELOPE_BYTES, OPEN, ScriptPersistStatus, ScriptResultEnvelope, ScriptResultStatus,
    ScriptReturnKind, decode_frame,
};

pub const SCRIPT_WATCH_MAX_MEMBERS: usize = MAX_TURNS;
pub const SCRIPT_WATCH_UNKNOWN_CODE: &str = "WATCH_RESULT_UNKNOWN";
pub const SCRIPT_WATCH_FAILED_CODE: &str = "WATCH_MEMBER_FAILED";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptWatchControl {
    pub request_view_id: String,
    pub request_ordinal: u64,
    pub status: ScriptResultStatus,
    pub count: u32,
    pub code: Option<String>,
}

fn valid_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 256
        && !text.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn valid_watch_id(text: &str) -> bool {
    is_command_uuid(text)
        && text.as_bytes()[14] == b'4'
        && matches!(text.as_bytes()[19], b'8' | b'9' | b'a' | b'b')
}

fn member_status(status: &str, archive_status: Option<&str>) -> ScriptResultStatus {
    if archive_status == Some("unconfirmed") {
        return ScriptResultStatus::Unknown;
    }
    match status {
        "completed" => ScriptResultStatus::Ok,
        "failed" | "interrupted" => ScriptResultStatus::Error,
        _ => ScriptResultStatus::Unknown,
    }
}

pub fn script_watch_aggregate_status<'a>(
    members: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
) -> (ScriptResultStatus, Option<&'static str>) {
    let mut failed = false;
    for (status, archive_status) in members {
        match member_status(status, archive_status) {
            ScriptResultStatus::Unknown => {
                return (ScriptResultStatus::Unknown, Some(SCRIPT_WATCH_UNKNOWN_CODE));
            }
            ScriptResultStatus::Error => failed = true,
            ScriptResultStatus::Ok => {}
        }
    }
    if failed {
        (ScriptResultStatus::Error, Some(SCRIPT_WATCH_FAILED_CODE))
    } else {
        (ScriptResultStatus::Ok, None)
    }
}

pub fn parse_script_watch_control(text: &str) -> Option<ScriptWatchControl> {
    let result: ScriptResultEnvelope = decode_frame(text, OPEN, CLOSE, MAX_ENVELOPE_BYTES)?;
    if !result.is_valid()
        || result.status != ScriptResultStatus::Ok
        || result.persist_status != ScriptPersistStatus::Unchanged
    {
        return None;
    }
    let control = result.result_control()?;
    if control.status != ScriptResultStatus::Ok
        || control.return_kind != ScriptReturnKind::Value
        || control.effect_count != 0
        || control.code.is_some()
        || control.line.is_some()
    {
        return None;
    }
    let ScriptReturn::Value(ScriptValue::Object(object)) = &result.value else {
        return None;
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "watch_id" | "turns" | "ref"))
    {
        return None;
    }
    let Some(ScriptValue::String(watch_id)) = object.get("watch_id") else {
        return None;
    };
    if !valid_watch_id(watch_id) {
        return None;
    }
    if let Some(reference) = object.get("ref")
        && !matches!(reference, ScriptValue::String(_))
    {
        return None;
    }
    let Some(ScriptValue::Array(turns)) = object.get("turns") else {
        return None;
    };
    if !(1..=SCRIPT_WATCH_MAX_MEMBERS).contains(&turns.len()) {
        return None;
    }
    let mut members = Vec::with_capacity(turns.len());
    for turn in turns {
        let ScriptValue::Object(fields) = turn else {
            return None;
        };
        if fields.keys().any(|key| {
            !matches!(
                key.as_str(),
                "chat_id"
                    | "turn_id"
                    | "status"
                    | "best_effort"
                    | "text"
                    | "title"
                    | "next_offset"
                    | "archive_status"
            )
        }) {
            return None;
        }
        let Some(ScriptValue::String(chat_id)) = fields.get("chat_id") else {
            return None;
        };
        let Some(ScriptValue::String(turn_id)) = fields.get("turn_id") else {
            return None;
        };
        let Some(ScriptValue::String(status)) = fields.get("status") else {
            return None;
        };
        if !valid_id(chat_id) || !valid_id(turn_id) {
            return None;
        }
        if !matches!(fields.get("best_effort"), Some(ScriptValue::Bool(_))) {
            return None;
        }
        if let Some(text) = fields.get("text")
            && !matches!(text, ScriptValue::String(_))
        {
            return None;
        }
        if let Some(title) = fields.get("title")
            && !matches!(title, ScriptValue::String(_))
        {
            return None;
        }
        if let Some(next_offset) = fields.get("next_offset") {
            let ScriptValue::Number(number) = next_offset else {
                return None;
            };
            if number
                .as_u64()
                .is_none_or(|value| value > u64::from(u32::MAX))
            {
                return None;
            }
        }
        let archive_status = match fields.get("archive_status") {
            None => None,
            Some(ScriptValue::String(value)) if valid_id(value) => Some(value.as_str()),
            Some(_) => return None,
        };
        members.push((status.as_str(), archive_status));
    }
    let (status, code) = script_watch_aggregate_status(members);
    Some(ScriptWatchControl {
        request_view_id: control.request_view_id,
        request_ordinal: control.request_ordinal,
        status,
        count: u32::try_from(turns.len()).ok()?,
        code: code.map(str::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use crate::script::{ScriptObject, ScriptReturn, ScriptValue};

    use super::*;

    const VIEW: &str = "41a9eae5-d032-4acd-97d9-411408afc8ae";

    fn member(index: usize, status: &str, archive_status: Option<&str>) -> ScriptValue {
        let mut fields = ScriptObject::from([
            (
                "chat_id".into(),
                ScriptValue::String("1796000000000001".into()),
            ),
            (
                "turn_id".into(),
                ScriptValue::String(format!("synthetic-turn-{index}")),
            ),
            ("status".into(), ScriptValue::String(status.into())),
            ("best_effort".into(), ScriptValue::Bool(false)),
            (
                "text".into(),
                ScriptValue::String("synthetic-private-text".into()),
            ),
        ]);
        if let Some(archive_status) = archive_status {
            fields.insert(
                "archive_status".into(),
                ScriptValue::String(archive_status.into()),
            );
        }
        ScriptValue::Object(fields)
    }

    fn frame(members: Vec<ScriptValue>) -> String {
        let object = ScriptObject::from([
            (
                "watch_id".into(),
                ScriptValue::String("33333333-3333-4333-8333-333333333333".into()),
            ),
            ("turns".into(), ScriptValue::Array(members)),
        ]);
        ScriptResultEnvelope::success(
            VIEW.into(),
            72,
            ScriptReturn::Value(ScriptValue::Object(object)),
            ScriptPersistStatus::Unchanged,
        )
        .to_control_input()
        .unwrap()
    }

    #[test]
    fn derives_watch_status_count_and_code_from_validated_members() {
        let ok = parse_script_watch_control(&frame(vec![
            member(0, "completed", Some("archived")),
            member(1, "completed", None),
        ]))
        .unwrap();
        assert_eq!(ok.request_view_id, VIEW);
        assert_eq!(ok.request_ordinal, 72);
        assert_eq!(ok.status, ScriptResultStatus::Ok);
        assert_eq!(ok.count, 2);
        assert_eq!(ok.code, None);

        let mut titled = match member(0, "completed", None) {
            ScriptValue::Object(fields) => fields,
            _ => panic!(),
        };
        titled.insert(
            "title".into(),
            ScriptValue::String("synthetic-child-title".into()),
        );
        let titled = parse_script_watch_control(&frame(vec![ScriptValue::Object(titled)])).unwrap();
        assert_eq!((titled.status, titled.count), (ScriptResultStatus::Ok, 1));

        for status in ["failed", "interrupted"] {
            let failed = parse_script_watch_control(&frame(vec![
                member(0, "completed", None),
                member(1, status, Some("archived")),
            ]))
            .unwrap();
            assert_eq!(failed.status, ScriptResultStatus::Error);
            assert_eq!(failed.count, 2);
            assert_eq!(failed.code.as_deref(), Some(SCRIPT_WATCH_FAILED_CODE));
        }

        for (status, archive) in [
            ("running", None),
            ("unknown", None),
            ("other", None),
            ("completed", Some("unconfirmed")),
            ("failed", Some("unconfirmed")),
        ] {
            let unknown =
                parse_script_watch_control(&frame(vec![member(0, status, archive)])).unwrap();
            assert_eq!(unknown.status, ScriptResultStatus::Unknown, "{status}");
            assert_eq!(unknown.count, 1);
            assert_eq!(unknown.code.as_deref(), Some(SCRIPT_WATCH_UNKNOWN_CODE));
        }
    }

    #[test]
    fn rejects_incomplete_or_ambiguous_watch_payloads() {
        assert!(parse_script_watch_control(&frame(vec![])).is_none());
        for watch_id in [
            "not-a-uuid",
            "33333333-3333-3333-8333-333333333333",
            "33333333-3333-4333-7333-333333333333",
        ] {
            let object = ScriptObject::from([
                ("watch_id".into(), ScriptValue::String(watch_id.into())),
                (
                    "turns".into(),
                    ScriptValue::Array(vec![member(0, "completed", None)]),
                ),
            ]);
            let control = ScriptResultEnvelope::success(
                VIEW.into(),
                72,
                ScriptReturn::Value(ScriptValue::Object(object)),
                ScriptPersistStatus::Unchanged,
            )
            .to_control_input()
            .unwrap();
            assert!(parse_script_watch_control(&control).is_none(), "{watch_id}");
        }
        let no_turns = ScriptObject::from([(
            "watch_id".into(),
            ScriptValue::String("33333333-3333-4333-8333-333333333333".into()),
        )]);
        let no_turns = ScriptResultEnvelope::success(
            VIEW.into(),
            72,
            ScriptReturn::Value(ScriptValue::Object(no_turns)),
            ScriptPersistStatus::Unchanged,
        )
        .to_control_input()
        .unwrap();
        assert!(parse_script_watch_control(&no_turns).is_none());

        let mut extra = match member(0, "completed", None) {
            ScriptValue::Object(fields) => fields,
            _ => panic!(),
        };
        extra.insert(
            "arbitrary".into(),
            ScriptValue::String("synthetic-private".into()),
        );
        assert!(parse_script_watch_control(&frame(vec![ScriptValue::Object(extra)])).is_none());

        let mut bad_offset = match member(0, "completed", None) {
            ScriptValue::Object(fields) => fields,
            _ => panic!(),
        };
        bad_offset.insert("next_offset".into(), ScriptValue::Bool(true));
        assert!(
            parse_script_watch_control(&frame(vec![ScriptValue::Object(bad_offset)])).is_none()
        );

        let mut bad_archive = match member(0, "completed", None) {
            ScriptValue::Object(fields) => fields,
            _ => panic!(),
        };
        bad_archive.insert(
            "archive_status".into(),
            ScriptValue::String("unconfirmed with space".into()),
        );
        assert!(
            parse_script_watch_control(&frame(vec![ScriptValue::Object(bad_archive)])).is_none()
        );

        let mut bad_title = match member(0, "completed", None) {
            ScriptValue::Object(fields) => fields,
            _ => panic!(),
        };
        bad_title.insert("title".into(), ScriptValue::Bool(true));
        assert!(parse_script_watch_control(&frame(vec![ScriptValue::Object(bad_title)])).is_none());
    }
}
