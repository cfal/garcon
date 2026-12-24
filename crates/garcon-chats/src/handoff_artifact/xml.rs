use std::{cell::RefCell, fmt::Write};

use garcon_base::task_worker::TaskFailure;
use garcon_contract::{
    chat_handoff_artifact_contracts::{
        CHAT_HANDOFF_ARTIFACT_EXCLUSION_CATEGORIES, CHAT_HANDOFF_ARTIFACT_FOLD,
        CHAT_HANDOFF_ARTIFACT_GAP_UNIT,
    },
    handoff_sizing::usable_handoff_token_budget,
};
use tokio_util::sync::CancellationToken;

use super::{
    HandoffRenderRequest, RenderedHandoffArtifact, check_cancelled,
    model::{Node, Selection, SourceFold},
    projection::select_handoff_artifact_entries,
};
use crate::{
    diagnostics::task_failure,
    token_fitting::budget::{
        TokenDocumentBudget, estimate_handoff_tokens, fit_estimated_token_document,
    },
    transcript_export::values::xml_attribute as attr,
};

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffXml {
    pub document: String,
    pub estimated_tokens: u64,
    pub metadata_passes: u8,
}

pub fn render_fitted_handoff_artifact(
    request: HandoffRenderRequest,
    source: SourceFold,
    stop: &CancellationToken,
) -> Result<Option<RenderedHandoffArtifact>, TaskFailure> {
    let usable = usable_handoff_token_budget(f64::from(request.context_window_tokens));
    let cost = |text: &str| estimate_handoff_tokens(text) as f64;
    let fixed_selection = select_handoff_artifact_entries(&source.entries, 0.0, &cost, stop)?;
    let fixed =
        render_handoff_artifact_xml(&request, &source, &fixed_selection, usable as u64, stop)?;
    let failure = RefCell::new(None);
    let fitted = fit_estimated_token_document(
        TokenDocumentBudget {
            usable_tokens: usable,
            fixed_frame_tokens: fixed.estimated_tokens as f64,
            maximum_entry_budget_tokens: None,
            minimum_entry_budget_tokens: Some(0.0),
        },
        |budget| {
            let result = (|| {
                let selection =
                    select_handoff_artifact_entries(&source.entries, budget, &cost, stop)?;
                let xml = render_handoff_artifact_xml(
                    &request,
                    &source,
                    &selection,
                    usable as u64,
                    stop,
                )?;
                Ok::<_, TaskFailure>((selection, xml))
            })();
            match result {
                Ok(value) => Some(value),
                Err(error) => {
                    failure.replace(Some(error));
                    None
                }
            }
        },
        |(_, xml)| &xml.document,
        |(selection, _)| Some(selection.admission_cost.0),
    );
    if let Some(error) = failure.into_inner() {
        return Err(error);
    }
    let Some(fitted) = fitted else {
        return Ok(None);
    };
    let (selection, xml) = fitted.value;
    if xml.estimated_tokens != fitted.estimated_tokens as u64 {
        return Err(TaskFailure::new(
            "Handoff artifact estimate diverged from the fitted document",
        ));
    }
    Ok(Some(RenderedHandoffArtifact {
        transcript_view_id: request.transcript_view_id,
        last_ordinal: request.last_ordinal,
        context_window_tokens: request.context_window_tokens,
        usable_token_budget: usable as u64,
        estimated_tokens: xml.estimated_tokens,
        source_entry_count: source.source_entry_count,
        eligible_entry_count: source.eligible_entry_count,
        excluded_entry_counts: source.excluded_entry_counts.clone(),
        included_entry_count: selection.included_entry_count,
        budget_omitted_entry_count: selection.budget_omitted_entry_count,
        abridged_entry_count: selection.abridged_entry_count,
        gap_count: selection.gap_count,
        projection_truncated: selection.projection_truncated,
        document_code_units: garcon_js::utf16::len(&xml.document) as u64,
        document: xml.document,
        fit_correction_passes: fitted.correction_passes,
        metadata_passes: xml.metadata_passes,
    }))
}

pub fn render_handoff_artifact_xml(
    req: &HandoffRenderRequest,
    source: &SourceFold,
    selection: &Selection<'_>,
    usable: u64,
    stop: &CancellationToken,
) -> Result<HandoffXml, TaskFailure> {
    let mut declared = 0;
    for pass in 1..=4 {
        check_cancelled(stop)?;
        let document = render(req, source, selection, usable, declared, stop)?;
        let estimate = estimate_handoff_tokens(&document) as u64;
        if estimate == declared {
            return Ok(HandoffXml {
                document,
                estimated_tokens: estimate,
                metadata_passes: pass,
            });
        }
        declared = estimate;
    }
    Err(TaskFailure::new(
        "Handoff artifact token metadata did not converge",
    ))
}

fn render(
    req: &HandoffRenderRequest,
    source: &SourceFold,
    selection: &Selection<'_>,
    usable: u64,
    estimate: u64,
    stop: &CancellationToken,
) -> Result<String, TaskFailure> {
    let mut doc = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = writeln!(
        doc,
        "<handoff-artifact version=\"1\" fold=\"{CHAT_HANDOFF_ARTIFACT_FOLD}\" gap-unit=\"{CHAT_HANDOFF_ARTIFACT_GAP_UNIT}\" chat-id=\"{}\" transcript-view-id=\"{}\" last-ordinal=\"{}\" context-window-tokens=\"{}\" usable-token-budget=\"{usable}\" estimated-tokens=\"{estimate}\" source-entries=\"{}\" eligible-entries=\"{}\" included-entries=\"{}\" budget-omitted-entries=\"{}\" abridged-entries=\"{}\" gaps=\"{}\" projection-truncated=\"{}\">",
        attr(req.chat.id.as_str()),
        attr(&req.transcript_view_id),
        req.last_ordinal,
        req.context_window_tokens,
        source.source_entry_count,
        source.eligible_entry_count,
        selection.included_entry_count,
        selection.budget_omitted_entry_count,
        selection.abridged_entry_count,
        selection.gap_count,
        selection.projection_truncated
    );
    let _ = write!(
        doc,
        "  <chat title=\"{}\" agent=\"{}\"",
        attr(&req.chat.title),
        attr(&req.chat.agent_id)
    );
    if let Some(model) = &req.chat.model {
        let _ = write!(doc, " model=\"{}\"", attr(model));
    }
    doc.push_str("/>\n");

    let mut excluding = false;
    for category in CHAT_HANDOFF_ARTIFACT_EXCLUSION_CATEGORIES {
        if let Some(count) = source
            .excluded_entry_counts
            .iter()
            .find(|entry| entry.category == category)
            .filter(|entry| entry.count > 0)
        {
            if !excluding {
                doc.push_str("  <fixed-fold-excluded");
                excluding = true;
            }
            let category = serde_json::to_value(category).map_err(|error| task_failure(&error))?;
            let _ = write!(
                doc,
                " {}=\"{}\"",
                category.as_str().unwrap_or_default(),
                count.count
            );
        }
    }
    if excluding {
        doc.push_str("/>\n");
    }
    if source.has_publication_gap {
        doc.push_str("  <publication-gap>Some earlier output was not delivered. Retained command results do not establish complete output.</publication-gap>\n");
    }
    if selection.nodes.is_empty() {
        doc.push_str("  <entries/>\n");
    } else {
        doc.push_str("  <entries>\n");
        for node in &selection.nodes {
            check_cancelled(stop)?;
            match node {
                Node::Entry { entry } => {
                    let _ = writeln!(doc, "{}", entry.xml);
                }
                Node::Gap { gap } => {
                    doc.push_str("    <gap");
                    if let Some(after) = gap.after_ordinal {
                        let _ = write!(doc, " after-ordinal=\"{after}\"");
                    }
                    if let Some(before) = gap.before_ordinal {
                        let _ = write!(doc, " before-ordinal=\"{before}\"");
                    }
                    let _ = writeln!(
                        doc,
                        " omitted-entries=\"{}\"/>",
                        gap.omitted_eligible_entry_count
                    );
                }
            }
        }
        doc.push_str("  </entries>\n");
    }
    doc.push_str("</handoff-artifact>\n");
    Ok(doc)
}
