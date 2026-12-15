use garcon_contract::{
    error_codes::ErrorCode,
    public_refusal::PublicRefusal,
    tickets::{Ticket, TicketActor, TicketComment, TicketErrorCode, TicketPriority, TicketStatus},
};

use super::{TicketDomainError, TicketRefusal, ticket_refusal};
use crate::domain_error::DomainError;

fn synthetic_actor() -> TicketActor {
    TicketActor::Executor {
        executor_id: "executor-synthetic".to_owned(),
        declared_chat_id: None,
    }
}

fn synthetic_ticket() -> Ticket {
    Ticket {
        id: "ticket-synthetic".to_owned(),
        number: 7,
        revision: 3,
        title: "Synthetic ticket".to_owned(),
        description: "Synthetic description".to_owned(),
        project: "synthetic-project".to_owned(),
        status: TicketStatus::Open,
        resolution: None,
        priority: TicketPriority::P2,
        labels: Vec::new(),
        assignee: None,
        parent_id: None,
        created_at: "2026-01-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
        created_by: synthetic_actor(),
    }
}

fn synthetic_comment() -> TicketComment {
    TicketComment {
        id: "comment-synthetic".to_owned(),
        ticket_id: "ticket-synthetic".to_owned(),
        sequence: 1,
        revision: 2,
        body: Some("Synthetic comment".to_owned()),
        deleted_at: None,
        author: synthetic_actor(),
        created_at: "2026-01-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
    }
}

fn ticket_code(code: ErrorCode) -> TicketErrorCode {
    TicketErrorCode::try_from(code).unwrap()
}

#[test]
fn a_ticket_error_resolves_to_its_public_refusal_and_snapshots_and_no_other_error_does() {
    let ticket = synthetic_ticket();
    let comment = synthetic_comment();
    let conflict = TicketDomainError::new(
        ticket_code(ErrorCode::TICKET_COMMENT_REVISION_CONFLICT),
        "Synthetic conflict",
        Some(ticket.clone()),
        Some(comment.clone()),
    );
    assert_eq!(
        ticket_refusal(&conflict),
        Some(TicketRefusal {
            refusal: PublicRefusal {
                status: 409,
                code: "TICKET_COMMENT_REVISION_CONFLICT",
                message: "Synthetic conflict",
                retryable: false,
            },
            current_ticket: Some(&ticket),
            current_comment: Some(&comment),
        })
    );
    let changed = TicketDomainError::new(
        ticket_code(ErrorCode::TICKET_COLLECTION_CHANGED),
        "Synthetic change",
        None,
        None,
    );
    assert_eq!(
        ticket_refusal(&changed),
        Some(TicketRefusal {
            refusal: PublicRefusal {
                status: 409,
                code: "TICKET_COLLECTION_CHANGED",
                message: "Synthetic change",
                retryable: true,
            },
            current_ticket: None,
            current_comment: None,
        })
    );
    let domain = DomainError::new(
        ErrorCode::VALIDATION_FAILED,
        "Synthetic validation",
        400,
        false,
    );
    assert_eq!(
        ticket_refusal(&domain),
        Some(TicketRefusal {
            refusal: PublicRefusal {
                status: 400,
                code: "VALIDATION_FAILED",
                message: "Synthetic validation",
                retryable: false,
            },
            current_ticket: None,
            current_comment: None,
        })
    );
    assert_eq!(
        ticket_refusal(&std::io::Error::other("Synthetic failure")),
        None
    );
}

#[test]
fn a_plain_domain_error_outside_the_error_statuses_resolves_to_an_internal_error_refusal() {
    for (status, retryable) in [
        (0, false),
        (200, true),
        (399, false),
        (600, true),
        (999, false),
        (u16::MAX, true),
    ] {
        let domain = DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            "Synthetic out-of-range refusal",
            status,
            retryable,
        );
        assert_eq!(
            ticket_refusal(&domain),
            Some(TicketRefusal {
                refusal: PublicRefusal {
                    status: 500,
                    code: "VALIDATION_FAILED",
                    message: "Synthetic out-of-range refusal",
                    retryable,
                },
                current_ticket: None,
                current_comment: None,
            }),
            "{status}"
        );
    }
}
