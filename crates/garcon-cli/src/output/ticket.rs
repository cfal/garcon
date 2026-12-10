use garcon_contract::{
    ticket_commands::{HttpTicketMutationRequest, TicketMutationPayload},
    tickets::{
        TicketActivity, TicketActivityAction, TicketActor, TicketDetail, TicketLinkKind,
        TicketOwner, TicketPage, TicketPriority, TicketResolution, TicketSequencePage,
        TicketStatus, TicketWriteResult,
    },
};
use garcon_js::json::{self, Opaque};
use serde::Serialize;

use crate::{
    args::connection_options::{CliConnectionOptions, connection_option_entries},
    output::terminal::{terminal_body, terminal_line},
};

pub fn ticket_json_output(value: &impl Serialize) -> Result<String, serde_json::Error> {
    let value = serde_json::to_value(value)?;
    Ok(terminal_line(&json::stringify(&value)))
}

pub fn ticket_shell_argument(value: &str) -> String {
    format!(
        "$'{}'",
        terminal_line(&value.replace('\\', "\\\\").replace('\'', "\\'"))
    )
}

pub fn ticket_retry_diagnostic(
    request: &HttpTicketMutationRequest,
    kind: &str,
    connection: &CliConnectionOptions,
    executor_id: &str,
) -> String {
    let mut flags = vec![
        format!(
            "--request-id {}",
            ticket_shell_argument(&request.request_id)
        ),
        format!(
            "--expected-store-id {}",
            ticket_shell_argument(&request.expected_store_id)
        ),
    ];
    let mut lines = vec![
        format!("Request: {}", request.request_id),
        format!("Store: {}", request.expected_store_id),
    ];
    if executor_id != "local" {
        lines.push("Retry from this executor. Switching to Local or another executor does not deduplicate this request.".into());
    }
    if let TicketMutationPayload::Create { input } = &request.payload {
        let project = &input.project.project;
        lines.push(format!("Project ({kind}): {}", terminal_line(project)));
        if kind != "explicit" {
            flags.push(format!("--project {}", ticket_shell_argument(project)));
        }
    }
    let prefix = std::iter::once("garcon-cli".into())
        .chain(
            connection_option_entries(connection)
                .into_iter()
                .flat_map(|(flag, value)| [flag.to_owned(), ticket_shell_argument(value)]),
        )
        .collect::<Vec<_>>()
        .join(" ");
    lines.push(format!("Retry command prefix: {prefix}"));
    lines.push(format!(
        "Reuse the same ticket operation and body, replacing or adding: {}",
        flags.join(" ")
    ));
    lines.join("\n")
}

fn owner_text(owner: Option<&TicketOwner>) -> String {
    match owner {
        Some(TicketOwner::Executor { executor_id }) => format!("Executor {executor_id}"),
        Some(TicketOwner::Chat { chat_id }) => format!("Chat {chat_id}"),
        Some(TicketOwner::User { owner_key }) => owner_key.clone(),
        None => "Unassigned".into(),
    }
}

fn actor_text(actor: &TicketActor) -> String {
    let (mut label, declared) = match actor {
        TicketActor::Chat { chat_id, .. } => return format!("Chat {chat_id}"),
        TicketActor::Executor {
            executor_id,
            declared_chat_id,
        } => (format!("Executor {executor_id}"), declared_chat_id),
        TicketActor::User {
            username,
            declared_chat_id,
            ..
        } => (username.clone(), declared_chat_id),
    };
    if let Some(id) = declared.as_ref().filter(|id| !id.is_empty()) {
        label.push_str(&format!(" (declared for chat {id})"));
    }
    label
}

fn ticket_header(
    id: &str,
    status: TicketStatus,
    resolution: Option<TicketResolution>,
    priority: TicketPriority,
    owner: Option<&TicketOwner>,
    title: &str,
) -> String {
    let status = match status {
        TicketStatus::Open => "Open",
        TicketStatus::InProgress => "In progress",
        TicketStatus::InReview => "In review",
        TicketStatus::Closed => "Closed",
    };
    let status = match resolution {
        Some(TicketResolution::Done) => format!("{status} (done)"),
        Some(TicketResolution::Canceled) => format!("{status} (canceled)"),
        None => status.into(),
    };
    let priority = match priority {
        TicketPriority::P0 => "Urgent",
        TicketPriority::P1 => "High",
        TicketPriority::P2 => "Normal",
        TicketPriority::P3 => "Low",
    };
    [id, &status, priority, &owner_text(owner), title]
        .iter()
        .map(|line| terminal_line(line))
        .collect::<Vec<_>>()
        .join("  ")
}

fn kind_text(kind: TicketLinkKind) -> &'static str {
    match kind {
        TicketLinkKind::Blocks => "blocks",
        TicketLinkKind::Related => "related",
    }
}

pub fn format_ticket_list(page: &TicketPage) -> String {
    let mut lines = page
        .items
        .iter()
        .map(|ticket| {
            ticket_header(
                &ticket.id,
                ticket.status,
                ticket.resolution,
                ticket.priority,
                ticket.assignee.as_ref(),
                &ticket.title,
            )
        })
        .collect::<Vec<_>>();
    if lines.is_empty() {
        lines.push("No tickets match.".into());
    }
    let revision = page.version.collection_revision;
    lines.push(format!(
        "Store: {} \u{b7} collection revision: {revision}",
        page.version.store_id
    ));
    if let Some(next) = page.next_before_number {
        lines.push(format!(
            "More: --before-number {next} --expected-collection-revision {revision}"
        ));
    }
    lines.join("\n")
}

pub fn format_ticket_detail(detail: &TicketDetail) -> String {
    let ticket = &detail.ticket;
    let labels = ticket
        .labels
        .iter()
        .map(|label| terminal_line(label))
        .collect::<Vec<_>>()
        .join(", ");
    let mut lines = vec![
        ticket_header(
            &ticket.id,
            ticket.status,
            ticket.resolution,
            ticket.priority,
            ticket.assignee.as_ref(),
            &ticket.title,
        ),
        format!("Revision: {}", ticket.revision),
        format!("Project: {}", terminal_line(&ticket.project)),
        format!(
            "Labels: {}",
            if labels.is_empty() { "None" } else { &labels }
        ),
        format!("Parent: {}", ticket.parent_id.as_deref().unwrap_or("None")),
        format!(
            "Created by: {}",
            terminal_line(&actor_text(&ticket.created_by))
        ),
        String::new(),
        ticket
            .description
            .as_deref()
            .map(terminal_body)
            .unwrap_or_else(|| "(Description not requested)".into()),
    ];
    for link in &detail.links {
        lines.push(format!(
            "{} {} {}",
            link.source_id,
            kind_text(link.kind),
            link.target_id
        ));
    }
    for view in &detail.comments.items {
        let comment = &view.comment;
        lines.extend([
            String::new(),
            format!(
                "{} \u{b7} revision {} \u{b7} {} \u{b7} {}",
                comment.id,
                comment.revision,
                terminal_line(&actor_text(&comment.author)),
                comment.created_at
            ),
            comment
                .body
                .as_deref()
                .map(terminal_body)
                .unwrap_or_else(|| "(Removed; previous versions remain in activity)".into()),
        ]);
    }
    let revision = detail.version.collection_revision;
    lines.push(format!(
        "Store: {} \u{b7} collection revision: {revision}",
        detail.version.store_id
    ));
    if let Some(next) = detail.comments.next_before_sequence {
        lines.push(format!("More comments: --before-comment-sequence {next} --expected-collection-revision {revision}"));
    }
    lines.join("\n")
}

pub fn format_ticket_history(
    page: &TicketSequencePage<TicketActivity>,
) -> Result<String, serde_json::Error> {
    use TicketActivityAction::*;
    let mut lines = Vec::new();
    for activity in &page.items {
        let kind = match activity.action {
            Created { .. } => "created",
            Updated(_) => "updated",
            Claimed(_) => "claimed",
            Released(_) => "released",
            Closed(_) => "closed",
            Reopened(_) => "reopened",
            CommentAdded(_) => "comment-added",
            CommentEdited(_) => "comment-edited",
            CommentRemoved(_) => "comment-removed",
            Linked(_) => "linked",
            Unlinked(_) => "unlinked",
        };
        let base = &activity.base;
        lines.push(format!(
            "{} \u{b7} {} \u{b7} {} \u{b7} {kind}",
            base.sequence,
            base.at,
            terminal_line(&actor_text(&base.actor))
        ));
        match &activity.action {
            Updated(changes) | Claimed(changes) | Released(changes) | Closed(changes)
            | Reopened(changes) => {
                for change in &changes.changes {
                    let change = serde_json::to_value(change)?;
                    lines.push(format!(
                        "  {}: {} \u{2192} {}",
                        change["field"].as_str().unwrap_or_default(),
                        ticket_json_output(&Opaque::from(change["before"].clone()))?,
                        ticket_json_output(&Opaque::from(change["after"].clone()))?,
                    ));
                }
            }
            CommentAdded(change) | CommentEdited(change) | CommentRemoved(change) => {
                lines.extend([
                    format!("  {}", change.comment_id),
                    format!(
                        "Before: {}",
                        terminal_body(change.before.as_deref().unwrap_or("(none)"))
                    ),
                    format!(
                        "After: {}",
                        terminal_body(change.after.as_deref().unwrap_or("(removed)"))
                    ),
                ]);
            }
            Linked(link) | Unlinked(link) => lines.push(format!(
                "  {} {} {}",
                link.source_id,
                kind_text(link.kind),
                link.target_id
            )),
            Created { ticket } => lines.push(format!("  {}", terminal_line(&ticket.title))),
        }
    }
    if lines.is_empty() {
        lines.push("No activity.".into());
    }
    if let Some(next) = page.next_before_sequence {
        lines.push(format!("More: --before-sequence {next}"));
    }
    Ok(lines.join("\n"))
}

pub fn format_ticket_mutation(result: &TicketWriteResult) -> String {
    let ticket = &result.ticket;
    let mut lines = vec![
        ticket_header(
            &ticket.id,
            ticket.status,
            ticket.resolution,
            ticket.priority,
            ticket.assignee.as_ref(),
            &ticket.title,
        ),
        format!("Revision: {}", ticket.revision),
    ];
    if let Some(comment) = &result.comment {
        lines.push(format!(
            "Comment: {} \u{b7} revision {}",
            comment.id, comment.revision
        ));
    }
    if let Some(related) = &result.related_ticket {
        lines.push(format!(
            "Related ticket: {} \u{b7} revision {}",
            related.id, related.revision
        ));
    }
    lines.join("\n")
}
