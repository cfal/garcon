use serde::{Deserialize, de::IgnoredAny};
use serde_json::Value;

use crate::{ticket_records::*, ticket_validation::*, tickets::*};

fn items<T>(
    value: &Value,
    parse: impl Fn(&Value) -> Result<T, TicketValidationError>,
    max: usize,
) -> Result<Vec<T>, TicketValidationError> {
    let Some(entries) = value.as_array().filter(|a| a.len() <= max) else {
        return ticket_invalid("Invalid ticket response items.");
    };
    entries.iter().map(parse).collect()
}

fn cursor(number: Option<f64>) -> Result<Option<u64>, TicketValidationError> {
    number
        .map(|number| {
            validate_integer(Some(number), "continuation", 1.0, MAX_SAFE_TICKET_INTEGER)
                .map(|value| value as u64)
        })
        .transpose()
}

pub fn parse_ticket_summary(value: &Value) -> Result<TicketSummary, TicketValidationError> {
    let Some(mut raw) = value.as_object().cloned() else {
        return ticket_invalid("Invalid ticket summary.");
    };
    let blocked_by_count = raw.shift_remove("blockedByCount").unwrap_or(Value::Null);
    let comment_count = raw.shift_remove("commentCount").unwrap_or(Value::Null);
    if raw.contains_key("description") {
        return ticket_invalid("Ticket summary contains a description.");
    }
    raw.insert("description".into(), Value::String(String::new()));
    let Ticket {
        id,
        number,
        revision,
        title,
        description: _,
        project,
        status,
        resolution,
        priority,
        labels,
        assignee,
        parent_id,
        created_at,
        updated_at,
        created_by,
    } = parse_ticket(&Value::Object(raw))?;
    Ok(TicketSummary {
        id,
        number,
        revision,
        title,
        project,
        status,
        resolution,
        priority,
        labels,
        assignee,
        parent_id,
        created_at,
        updated_at,
        created_by,
        blocked_by_count: ticket_integer(
            &blocked_by_count,
            "blockedByCount",
            Some(0.0),
            Some(TICKET_LIMITS.links as f64),
        )? as u64,
        comment_count: ticket_integer(&comment_count, "commentCount", Some(0.0), None)? as u64,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TicketPageHeader {
    store_id: String,
    collection_revision: f64,
    #[serde(rename = "items")]
    _items: IgnoredAny,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    next_before_number: Option<f64>,
}

impl TicketPage {
    pub fn decode(value: &Value) -> Result<Self, TicketValidationError> {
        let header: TicketPageHeader = crate::strict_json::decode(value)
            .map_err(|error| TicketValidationError::new(error.to_string()))?;
        let entries = items(&value["items"], parse_ticket_summary, TICKET_LIMITS.page)?;
        let next_before_number = cursor(header.next_before_number)?;
        if entries.windows(2).any(|w| w[1].number >= w[0].number)
            || next_before_number.is_some()
                && next_before_number != entries.last().map(|entry| entry.number)
        {
            return ticket_invalid("Invalid ticket page ordering or continuation.");
        }
        Ok(Self {
            version: ticket_version(header.store_id, header.collection_revision)?,
            items: entries,
            next_before_number,
        })
    }
}

pub fn parse_ticket_page(value: &Value) -> Result<TicketPage, TicketValidationError> {
    TicketPage::decode(value)
}

pub fn parse_ticket_comment_view(
    value: &Value,
) -> Result<TicketCommentView, TicketValidationError> {
    let Some(mut raw) = value.as_object().cloned() else {
        return ticket_invalid("Invalid comment view.");
    };
    let can_edit = raw.shift_remove("canEdit").unwrap_or(Value::Null);
    let comment = parse_ticket_comment(&Value::Object(raw))?;
    let can_edit = ticket_boolean(&can_edit)?;
    if can_edit && comment.deleted_at.is_some() {
        return ticket_invalid("A removed comment cannot be editable.");
    }
    Ok(TicketCommentView { comment, can_edit })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TicketSequenceHeader {
    store_id: String,
    collection_revision: f64,
    #[serde(rename = "items")]
    _items: IgnoredAny,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    next_before_sequence: Option<f64>,
}

fn sequence_page<T>(
    value: &Value,
    parse: impl Fn(&Value) -> Result<T, TicketValidationError>,
    identity: impl Fn(&T) -> (&str, u64),
) -> Result<TicketSequencePage<T>, TicketValidationError> {
    let header: TicketSequenceHeader = crate::strict_json::decode(value)
        .map_err(|error| TicketValidationError::new(error.to_string()))?;
    let entries = items(&value["items"], parse, TICKET_LIMITS.page)?;
    let next_before_sequence = cursor(header.next_before_sequence)?;
    if entries.windows(2).any(|pair| {
        let (left_id, left_seq) = identity(&pair[0]);
        let (right_id, right_seq) = identity(&pair[1]);
        left_id != right_id || left_seq >= right_seq
    }) || next_before_sequence.is_some()
        && next_before_sequence != entries.first().map(|entry| identity(entry).1)
    {
        return ticket_invalid("Invalid ticket sequence ordering or continuation.");
    }
    Ok(TicketSequencePage {
        version: ticket_version(header.store_id, header.collection_revision)?,
        items: entries,
        next_before_sequence,
    })
}

pub fn parse_ticket_comments_page(
    value: &Value,
) -> Result<TicketSequencePage<TicketCommentView>, TicketValidationError> {
    sequence_page(value, parse_ticket_comment_view, |entry| {
        (&entry.comment.ticket_id, entry.comment.sequence)
    })
}

pub fn parse_ticket_history_page(
    value: &Value,
) -> Result<TicketSequencePage<TicketActivity>, TicketValidationError> {
    sequence_page(value, parse_ticket_activity, |entry| {
        (&entry.base.ticket_id, entry.base.sequence)
    })
}

impl TicketHistoryQuery {
    pub fn decode_response(
        &self,
        value: &Value,
    ) -> Result<TicketSequencePage<TicketActivity>, TicketValidationError> {
        let page = parse_ticket_history_page(value)?;
        if page
            .items
            .iter()
            .any(|item| item.base.ticket_id != self.ticket_id)
        {
            return ticket_invalid("History belongs to another ticket");
        }
        Ok(page)
    }
}

fn parse_link(value: &Value) -> Result<TicketLink, TicketValidationError> {
    ticket_record(value, &["sourceId", "targetId", "kind"])?;
    let source_id = stored_ticket_id(&value["sourceId"])?;
    let target_id = stored_ticket_id(&value["targetId"])?;
    if source_id == target_id {
        return ticket_invalid("Invalid self link.");
    }
    Ok(TicketLink {
        source_id,
        target_id,
        kind: ticket_link_kind(&value["kind"])?,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TicketDetailHeader {
    store_id: String,
    collection_revision: f64,
    #[serde(rename = "ticket")]
    _ticket: IgnoredAny,
    #[serde(rename = "links")]
    _links: IgnoredAny,
    #[serde(rename = "comments")]
    _comments: IgnoredAny,
}

pub fn parse_ticket_detail(value: &Value) -> Result<TicketDetail, TicketValidationError> {
    if !value["ticket"].is_object() {
        return ticket_invalid("Invalid ticket detail.");
    }
    let header: TicketDetailHeader = crate::strict_json::decode(value)
        .map_err(|error| TicketValidationError::new(error.to_string()))?;
    let ticket = parse_detail_ticket(&value["ticket"])?;
    let version = ticket_version(header.store_id, header.collection_revision)?;
    let comments = parse_ticket_comments_page(&value["comments"])?;
    let links = items(&value["links"], parse_link, TICKET_LIMITS.links)?;
    if comments.version != version
        || comments
            .items
            .iter()
            .any(|entry| entry.comment.ticket_id != ticket.id)
        || links
            .iter()
            .any(|link| link.source_id != ticket.id && link.target_id != ticket.id)
    {
        return ticket_invalid("Ticket detail projections disagree.");
    }
    Ok(TicketDetail {
        version,
        ticket,
        links,
        comments,
    })
}

impl TicketReadQuery {
    pub fn decode_response(&self, value: &Value) -> Result<TicketDetail, TicketValidationError> {
        let detail = parse_ticket_detail(value)?;
        if detail.ticket.id != self.ticket_id {
            return ticket_invalid("Ticket ID disagrees with the request");
        }
        Ok(detail)
    }
}

pub fn parse_ticket_project_default(
    value: &Value,
) -> Result<TicketProjectDefault, TicketValidationError> {
    crate::strict_json::decode(value).map_err(|error| TicketValidationError::new(error.to_string()))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn activity(sequence: u64, ticket_id: &str) -> Value {
        json!({
            "sequence": sequence, "ticketId": ticket_id, "at": "2026-01-01T00:00:00.000Z",
            "actor": {"kind":"user", "username":"local", "principalMode":"local", "declaredChatId":null},
            "source": null, "action": "updated", "changes": [],
        })
    }

    #[test]
    fn history_requires_increasing_sequences_for_one_ticket_and_the_first_cursor() {
        let page = json!({
            "storeId": "11111111-1111-4111-8111-111111111111",
            "collectionRevision": 0.0, "items": [activity(2,"G-1"), activity(5,"G-1")],
            "nextBeforeSequence": 2.0,
        });
        let parsed = parse_ticket_history_page(&page).unwrap();
        assert_eq!(parsed.next_before_sequence, Some(2));
        assert_eq!(parsed.items[1].base.sequence, 5);
        assert_eq!(
            parse_ticket_history_page(&serde_json::to_value(&parsed).unwrap()).unwrap(),
            parsed
        );
        for (reason, second) in [
            ("mixed tickets", activity(5, "G-2")),
            ("duplicate sequence", activity(2, "G-1")),
            ("descending sequence", activity(1, "G-1")),
        ] {
            let mut invalid = page.clone();
            invalid["items"][1] = second;
            assert!(parse_ticket_history_page(&invalid).is_err(), "{reason}");
        }
        for cursor in [json!(5), json!(0), json!(2.5), json!("2")] {
            let mut invalid = page.clone();
            invalid["nextBeforeSequence"] = cursor;
            assert!(
                parse_ticket_history_page(&invalid).is_err(),
                "invalid cursor"
            );
        }
    }

    #[test]
    fn history_and_comments_require_a_closed_header_and_present_nullable_sequence() {
        let page = json!({
            "storeId": "11111111-1111-4111-8111-111111111111",
            "collectionRevision": 9_007_199_254_740_991_u64, "items": [], "nextBeforeSequence": null,
        });
        assert!(parse_ticket_history_page(&page).unwrap().items.is_empty());
        assert!(parse_ticket_comments_page(&page).unwrap().items.is_empty());
        for key in [
            "items",
            "nextBeforeSequence",
            "storeId",
            "collectionRevision",
        ] {
            let mut invalid = page.clone();
            invalid.as_object_mut().unwrap().shift_remove(key);
            assert!(
                parse_ticket_history_page(&invalid).is_err(),
                "missing {key}"
            );
            assert!(
                parse_ticket_comments_page(&invalid).is_err(),
                "missing {key}"
            );
        }
        for (key, value) in [
            ("storeId", json!("invalid")),
            ("collectionRevision", json!(9_007_199_254_740_992_u64)),
            ("nextBeforeNumber", Value::Null),
            ("nextBeforeSequence", json!(1)),
            ("items", json!({})),
        ] {
            let mut invalid = page.clone();
            invalid[key] = value;
            assert!(
                parse_ticket_history_page(&invalid).is_err(),
                "invalid {key}"
            );
            assert!(
                parse_ticket_comments_page(&invalid).is_err(),
                "invalid {key}"
            );
        }
    }

    fn summary(number: u64) -> Value {
        json!({
            "id": format!("G-{number}"), "number": number, "revision": 1,
            "title": "Synthetic", "project": "Synthetic project", "status": "open",
            "resolution": null, "priority": 2, "labels": [], "assignee": null, "parentId": null,
            "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
            "createdBy": {"kind":"user", "username":"local", "principalMode":"local", "declaredChatId":null},
            "blockedByCount": 0, "commentCount": 1
        })
    }

    fn detail() -> Value {
        let mut ticket = summary(1);
        let fields = ticket.as_object_mut().unwrap();
        fields.shift_remove("blockedByCount");
        fields.shift_remove("commentCount");
        ticket["description"] = Value::Null;
        let store = "11111111-1111-4111-8111-111111111111";
        json!({
            "storeId": store, "collectionRevision": 1.0, "ticket": ticket,
            "links": [{"sourceId":"G-2", "targetId":"G-1", "kind":"related"}],
            "comments": {"storeId": store, "collectionRevision": 1, "items": [], "nextBeforeSequence": null}
        })
    }

    #[test]
    fn write_result_requires_success_and_validates_present_projections() {
        let mut result = detail();
        let fields = result.as_object_mut().unwrap();
        fields.shift_remove("links");
        fields.shift_remove("comments");
        result["success"] = json!(true);
        result["ticket"]["description"] = json!("");
        let parsed = parse_ticket_write_result(&result).unwrap();
        assert_eq!(
            serde_json::to_value(parsed).unwrap()["ticket"],
            result["ticket"]
        );
        for (key, bad) in [
            ("success", json!(false)),
            ("success", json!(1)),
            ("comment", Value::Null),
            ("relatedTicket", Value::Null),
            ("unexpected", Value::Null),
            ("collectionRevision", json!(-1)),
        ] {
            let mut invalid = result.clone();
            invalid[key] = bad;
            assert!(
                parse_ticket_write_result(&invalid).is_err(),
                "invalid {key}"
            );
        }
        result["relatedTicket"] = result["ticket"].clone();
        result["relatedTicket"]["id"] = json!("G-2");
        result["relatedTicket"]["number"] = json!(2);
        assert_eq!(
            parse_ticket_write_result(&result)
                .unwrap()
                .related_ticket
                .unwrap()
                .id,
            "G-2"
        );
    }

    #[test]
    fn ticket_detail_requires_a_description_key_but_allows_a_null_projection() {
        let mut page = detail();
        assert_eq!(parse_ticket_detail(&page).unwrap().ticket.description, None);
        assert!(parse_ticket(&page["ticket"]).is_err(), "stored null");
        for text in ["", "Synthetic description"] {
            page["ticket"]["description"] = json!(text);
            let parsed = parse_ticket_detail(&page).unwrap();
            assert_eq!(parsed.ticket.description.as_deref(), Some(text));
            assert_eq!(parse_ticket(&page["ticket"]).unwrap().description, text);
            assert_eq!(
                parse_ticket_detail(&serde_json::to_value(&parsed).unwrap()).unwrap(),
                parsed
            );
        }
        page["ticket"]["description"] = json!("x".repeat(TICKET_LIMITS.body_bytes + 1));
        assert!(parse_ticket_detail(&page).is_err(), "oversized description");
        page["ticket"]
            .as_object_mut()
            .unwrap()
            .shift_remove("description");
        assert!(parse_ticket_detail(&page).is_err(), "missing description");
    }

    #[test]
    fn ticket_detail_checks_the_header_comment_version_and_link_endpoints() {
        let mut page = detail();
        page["links"][0] = json!({"sourceId":"G-1", "targetId":"G-2", "kind":"blocks"});
        assert!(parse_ticket_detail(&page).is_ok());
        for (key, value) in [
            ("extra", Value::Null),
            ("storeId", json!("invalid")),
            ("collectionRevision", json!(1.5)),
            ("links", json!({})),
        ] {
            let mut invalid = page.clone();
            invalid[key] = value;
            assert!(parse_ticket_detail(&invalid).is_err(), "invalid {key}");
        }
        let mut foreign = page.clone();
        foreign["comments"]["storeId"] = json!("22222222-2222-4222-8222-222222222222");
        assert!(parse_ticket_detail(&foreign).is_err(), "foreign store");
        page["links"][0]["sourceId"] = json!("G-3");
        assert!(parse_ticket_detail(&page).is_err(), "unrelated link");
        page["links"][0]["sourceId"] = json!("G-1");
        page["links"][0]["targetId"] = json!("G-1");
        assert!(parse_ticket_detail(&page).is_err(), "self link");
    }

    #[test]
    fn ticket_page_requires_a_closed_header_and_a_present_nullable_cursor() {
        let page = json!({
            "storeId": "11111111-1111-4111-8111-111111111111",
            "collectionRevision": 0.0, "items": [], "nextBeforeNumber": null,
        });
        let empty = TicketPage::decode(&page).unwrap();
        assert_eq!(empty.version.collection_revision, 0);
        assert!(empty.next_before_number.is_none());
        for field in ["storeId", "collectionRevision", "items", "nextBeforeNumber"] {
            let mut missing = page.clone();
            missing.as_object_mut().unwrap().shift_remove(field);
            assert!(TicketPage::decode(&missing).is_err(), "missing {field}");
        }
        for (field, value) in [
            ("extra", json!(true)),
            ("storeId", json!("not-a-store")),
            ("collectionRevision", json!(-1)),
            ("collectionRevision", json!(0.5)),
            ("collectionRevision", json!(9_007_199_254_740_992_u64)),
            ("items", json!({})),
            ("nextBeforeNumber", json!(1)),
        ] {
            let mut invalid = page.clone();
            invalid[field] = value;
            assert!(TicketPage::decode(&invalid).is_err(), "invalid {field}");
        }
    }

    #[test]
    fn ticket_page_bounds_descending_summaries_and_pins_the_last_number() {
        let page = json!({
            "storeId": "11111111-1111-4111-8111-111111111111",
            "collectionRevision": 9_007_199_254_740_991_u64,
            "items": [summary(3),summary(1)], "nextBeforeNumber": 1.0,
        });
        let parsed = TicketPage::decode(&page).unwrap();
        assert_eq!(parsed.next_before_number, Some(1));
        assert_eq!(parsed.items[0].id, "G-3");
        assert_eq!(
            TicketPage::decode(&serde_json::to_value(&parsed).unwrap()).unwrap(),
            parsed
        );
        for cursor in [json!(3), json!(0), json!(1.5), json!("1")] {
            let mut invalid = page.clone();
            invalid["nextBeforeNumber"] = cursor;
            assert!(TicketPage::decode(&invalid).is_err(), "wrong cursor");
        }
        let mut last = page;
        last["nextBeforeNumber"] = Value::Null;
        assert!(TicketPage::decode(&last).is_ok());
        for number in [3, 4] {
            last["items"][1] = summary(number);
            assert!(TicketPage::decode(&last).is_err(), "order {number}");
        }
        last["items"] = Value::Array((1..=TICKET_LIMITS.page as u64).rev().map(summary).collect());
        assert!(TicketPage::decode(&last).is_ok());
        last["items"]
            .as_array_mut()
            .unwrap()
            .insert(0, summary(TICKET_LIMITS.page as u64 + 1));
        assert!(TicketPage::decode(&last).is_err(), "oversized page");
    }
}
