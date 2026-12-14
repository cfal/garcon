use serde::{Deserialize, de::IgnoredAny};
use serde_json::Value;

use crate::{ticket_records::*, ticket_validation::*, tickets::*};

fn version(value: &Value) -> Result<TicketCollectionVersion, TicketValidationError> {
    Ok(TicketCollectionVersion {
        store_id: ticket_uuid(&value["storeId"], "storeId")?.into(),
        collection_revision: ticket_integer(
            &value["collectionRevision"],
            "collectionRevision",
            Some(0.0),
            None,
        )? as u64,
    })
}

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

fn cursor(value: &Value, key: &str) -> Result<Option<u64>, TicketValidationError> {
    if value.get(key) == Some(&Value::Null) {
        Ok(None)
    } else {
        ticket_integer(&value[key], "continuation", None, None).map(|v| Some(v as u64))
    }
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
        let next_before_number = header
            .next_before_number
            .map(|number| {
                validate_integer(Some(number), "continuation", 1.0, MAX_SAFE_TICKET_INTEGER)
            })
            .transpose()?
            .map(|number| number as u64);
        if entries.windows(2).any(|w| w[1].number >= w[0].number)
            || next_before_number.is_some()
                && next_before_number != entries.last().map(|entry| entry.number)
        {
            return ticket_invalid("Invalid ticket page ordering or continuation.");
        }
        validate_uuid(Some(&header.store_id), "storeId")?;
        let collection_revision = validate_integer(
            Some(header.collection_revision),
            "collectionRevision",
            0.0,
            MAX_SAFE_TICKET_INTEGER,
        )?;
        Ok(Self {
            version: TicketCollectionVersion {
                store_id: header.store_id,
                collection_revision: collection_revision as u64,
            },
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

fn sequence_page<T>(
    value: &Value,
    parse: impl Fn(&Value) -> Result<T, TicketValidationError>,
    identity: impl Fn(&T) -> (&str, u64),
) -> Result<TicketSequencePage<T>, TicketValidationError> {
    ticket_record(
        value,
        &[
            "storeId",
            "collectionRevision",
            "items",
            "nextBeforeSequence",
        ],
    )?;
    let entries = items(&value["items"], parse, TICKET_LIMITS.page)?;
    let next_before_sequence = cursor(value, "nextBeforeSequence")?;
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
        version: version(value)?,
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

pub fn parse_ticket_detail(value: &Value) -> Result<TicketDetail, TicketValidationError> {
    ticket_record(
        value,
        &[
            "storeId",
            "collectionRevision",
            "ticket",
            "links",
            "comments",
        ],
    )?;
    let ticket_value = &value["ticket"];
    let Some(raw) = ticket_value.as_object() else {
        return ticket_invalid("Invalid ticket detail.");
    };
    let omitted = raw.get("description") == Some(&Value::Null);
    let current = if omitted {
        let mut raw = raw.clone();
        raw.insert("description".into(), Value::String(String::new()));
        parse_ticket(&Value::Object(raw))?
    } else {
        parse_ticket(ticket_value)?
    };
    let version = version(value)?;
    let comments = parse_ticket_comments_page(&value["comments"])?;
    let links = items(&value["links"], parse_link, TICKET_LIMITS.links)?;
    if comments.version != version
        || comments
            .items
            .iter()
            .any(|entry| entry.comment.ticket_id != current.id)
        || links
            .iter()
            .any(|link| link.source_id != current.id && link.target_id != current.id)
    {
        return ticket_invalid("Ticket detail projections disagree.");
    }
    let Ticket {
        id,
        number,
        revision,
        title,
        description,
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
    } = current;
    Ok(TicketDetail {
        version,
        ticket: Ticket {
            id,
            number,
            revision,
            title,
            description: (!omitted).then_some(description),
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
        },
        links,
        comments,
    })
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
