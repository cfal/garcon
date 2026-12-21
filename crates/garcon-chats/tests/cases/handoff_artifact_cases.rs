use std::path::Path;

use garcon_cases::{CaseError, replay, round_tripped};
use garcon_chats::handoff_artifact::{
    HandoffRenderRequest,
    model::{EntryTag, Gap, Node, RenderedEntry, Selection, SourceEntry, SourceFold},
    projection::{
        fold_handoff_artifact_entries, render_handoff_artifact_entry,
        select_handoff_artifact_entries,
    },
    xml::{render_fitted_handoff_artifact, render_handoff_artifact_xml},
};
use garcon_contract::{
    chat_handoff_artifact_contracts::ChatHandoffArtifactExcludedEntryCount,
    chat_types::parse_chat_message,
    transcript_entry_categories::{TranscriptEntryCategory, is_transcript_entry_optional_category},
};
use garcon_ledger::export_fold::TranscriptExportEntry;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn category(value: &Value) -> TranscriptEntryCategory {
    if value == "conversation" {
        TranscriptEntryCategory::Conversation
    } else {
        TranscriptEntryCategory::Optional(is_transcript_entry_optional_category(value).unwrap())
    }
}

fn count(value: &Value) -> u64 {
    garcon_js::json::as_number(value).expect("typed count") as u64
}

fn entry(value: &Value) -> Result<SourceEntry, Box<dyn std::error::Error>> {
    let mut value = value.clone();
    for key in ["ordinal", "turn", "level"] {
        value[key] = json!(count(&value[key]));
    }
    Ok(serde_json::from_value(value)?)
}

fn source_fold(value: &Value) -> Result<SourceFold, Box<dyn std::error::Error>> {
    Ok(SourceFold {
        entries: value["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .map(entry)
            .collect::<Result<_, _>>()?,
        has_publication_gap: value["hasPublicationGap"] == true,
        source_entry_count: count(&value["sourceEntryCount"]),
        eligible_entry_count: count(&value["eligibleEntryCount"]),
        excluded_entry_counts: value["excludedEntryCounts"]
            .as_array()
            .ok_or("Expected exclusion counts")?
            .iter()
            .map(|item| ChatHandoffArtifactExcludedEntryCount {
                category: category(&item["category"]),
                count: count(&item["count"]),
            })
            .collect(),
    })
}

fn render_request(value: &Value) -> Result<HandoffRenderRequest, serde_json::Error> {
    serde_json::from_value(json!({
        "chat": value["chat"], "transcriptViewId": value["transcriptViewId"],
        "lastOrdinal": count(&value["lastOrdinal"]), "contextWindowTokens": count(&value["contextWindowTokens"]),
    }))
}

fn xml_case(value: &Value, stop: &CancellationToken) -> Result<Value, Box<dyn std::error::Error>> {
    let raw = &value["selection"];
    let raw_nodes = raw["nodes"].as_array().ok_or("Expected selection nodes")?;
    let sources = raw_nodes
        .iter()
        .filter(|node| node["kind"] == "entry")
        .map(|node| entry(&node["entry"]["source"]))
        .collect::<Result<Vec<_>, _>>()?;
    let mut sources = sources.iter();
    let nodes = raw_nodes
        .iter()
        .map(|node| {
            if node["kind"] == "entry" {
                let raw = &node["entry"];
                Ok::<_, Box<dyn std::error::Error>>(Node::Entry {
                    entry: RenderedEntry {
                        source: sources.next().ok_or("Expected selection source")?,
                        xml: raw["xml"].as_str().ok_or("Expected entry XML")?.into(),
                        abridged: raw["abridged"] == true,
                    },
                })
            } else {
                let raw = &node["gap"];
                let optional = |v: &Value| (!v.is_null()).then(|| count(v));
                Ok(Node::Gap {
                    gap: Gap {
                        after_ordinal: optional(&raw["afterOrdinal"]),
                        before_ordinal: optional(&raw["beforeOrdinal"]),
                        omitted_eligible_entry_count: count(&raw["omittedEligibleEntryCount"]),
                    },
                })
            }
        })
        .collect::<Result<_, _>>()?;
    let selection = Selection {
        nodes,
        admission_cost: garcon_js::Number(
            garcon_js::json::as_number(&raw["admissionCost"]).ok_or("Expected selection cost")?,
        ),
        included_entry_count: count(&raw["includedEntryCount"]),
        budget_omitted_entry_count: count(&raw["budgetOmittedEntryCount"]),
        abridged_entry_count: count(&raw["abridgedEntryCount"]),
        gap_count: count(&raw["gapCount"]),
        projection_truncated: raw["projectionTruncated"] == true,
    };
    Ok(serde_json::to_value(render_handoff_artifact_xml(
        &render_request(value)?,
        &source_fold(value)?,
        &selection,
        count(&value["usableTokenBudget"]),
        stop,
    )?)?)
}

fn dispatch(
    name: &str,
    args: &[Value],
    value: &Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let stop = CancellationToken::new();
    let result = match name {
        "foldHandoffArtifactEntries" => {
            let entries = value
                .as_array()
                .ok_or("Expected export entries")?
                .iter()
                .map(|row| {
                    Ok::<_, Box<dyn std::error::Error>>(TranscriptExportEntry::Message {
                        ordinal: count(&row["ordinal"]),
                        category: category(&row["category"]),
                        message: Box::new(
                            parse_chat_message(&row["message"])?.ok_or("Expected chat message")?,
                        ),
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            serde_json::to_value(fold_handoff_artifact_entries(&entries, &stop)?)?
        }
        "renderHandoffArtifactEntry" => {
            let entry = entry(value)?;
            let body = args.get(1).map_or(entry.body.as_deref(), Value::as_str);
            let abridged = args
                .get(2)
                .and_then(Value::as_bool)
                .unwrap_or(entry.abridged);
            json!(render_handoff_artifact_entry(&entry, body, abridged))
        }
        "renderFittedHandoffArtifact" => serde_json::to_value(render_fitted_handoff_artifact(
            render_request(value)?,
            source_fold(&value["sourceFold"])?,
            &stop,
        )?)?,
        "renderHandoffArtifactXml" => xml_case(value, &stop)?,
        _ => return Err("unknown handoff function".into()),
    };
    Ok(result)
}

#[test]
fn handoff_projection_and_xml_match_recorded_bun_cases() {
    let cases = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases");
    for name in ["handoff-artifact-projection", "handoff-artifact-xml"] {
        replay(cases.join(name), |name, args| {
            let value = round_tripped(name, args.first())?
                .ok_or_else(|| CaseError::undeliverable("missing input"))?;
            dispatch(name, args, &value).map_err(|error| CaseError::new("Error", error.to_string()))
        });
    }
}

fn source(ordinal: u64, turn: usize, user: bool, body: String) -> SourceEntry {
    SourceEntry {
        ordinal,
        turn,
        level: usize::from(!user),
        tag: if user {
            EntryTag::User
        } else {
            EntryTag::Assistant
        },
        body: Some(body),
        prefix_before_literal: None,
        abridged: false,
        attributes: Vec::new(),
    }
}

#[test]
fn emits_exact_leading_middle_trailing_and_all_omitted_eligible_gaps() {
    let entries = (1..=9)
        .map(|ordinal| {
            let user = ordinal % 2 == 0;
            source(
                ordinal,
                ((ordinal - 1) / 2) as usize,
                user,
                "x".repeat(if user { 10 } else { 1_000 }),
            )
        })
        .collect::<Vec<_>>();
    let stop = CancellationToken::new();
    let cost = |text: &str| garcon_js::utf16::len(text) as f64;
    let selected = select_handoff_artifact_entries(&entries, 500.0, &cost, &stop).unwrap();
    assert_eq!(selected.gap_count, 5);
    let nodes = selected
        .nodes
        .iter()
        .map(|node| match node {
            Node::Entry { entry } => (Some(entry.source.ordinal), None, 0),
            Node::Gap { gap } => (
                gap.after_ordinal,
                gap.before_ordinal,
                gap.omitted_eligible_entry_count,
            ),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        nodes,
        [
            (None, Some(2), 1),
            (Some(2), None, 0),
            (Some(2), Some(4), 1),
            (Some(4), None, 0),
            (Some(4), Some(6), 1),
            (Some(6), None, 0),
            (Some(6), Some(8), 1),
            (Some(8), None, 0),
            (Some(8), None, 1),
        ]
    );
    let omitted = select_handoff_artifact_entries(&entries, 0.0, &cost, &stop).unwrap();
    assert!(
        matches!(omitted.nodes.as_slice(), [Node::Gap { gap }] if gap.after_ordinal.is_none() && gap.before_ordinal.is_none() && gap.omitted_eligible_entry_count == 9)
    );
}

#[test]
fn refits_one_latest_source_element_without_splitting_unicode() {
    let entries = [source(1, 0, false, "\u{1f642}".repeat(200))];
    let selected = select_handoff_artifact_entries(
        &entries,
        120.0,
        &|text| garcon_js::utf16::len(text) as f64,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(selected.abridged_entry_count, 1);
    assert!(
        matches!(selected.nodes.as_slice(), [Node::Entry { entry }] if entry.xml.contains("abridged=\"true\"") && !entry.xml.contains('\u{fffd}'))
    );
}
