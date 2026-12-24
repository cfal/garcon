use std::rc::Rc;

use garcon_interface::domain_error::as_domain_error;
use garcon_ledger::{
    errors::LedgerCodecError,
    service::TranscriptLedgerService,
    store::{PinAcquireError, ProbeFailure, TranscriptLedgerStore},
};
use tokio::task::LocalSet;

use super::*;

const BLOCKED: &str = "1000000000000002";

fn refusals_with_admission(admission: LedgerAdmissionError) -> [TicketSourceRefusal; 2] {
    [
        TicketSourceRefusal::Key(LedgerKeyError::Admission(admission)),
        TicketSourceRefusal::Pin(PinAcquireError::Admission(admission).into()),
    ]
}

fn refusals_passed_through(failure: &ProbeFailure) -> Vec<TicketSourceRefusal> {
    let mut refusals = vec![
        TicketSourceRefusal::Key(LedgerKeyError::InvalidDirectoryName(
            LedgerCodecError::Type("synthetic".into()),
        )),
        TicketSourceRefusal::Pin(
            PinAcquireError::Fenced {
                chat_id: "fenced".into(),
                cause: LedgerAdmissionError::Retired.into(),
            }
            .into(),
        ),
        TicketSourceRefusal::Pin(PinAcquireError::ProbeFailed(failure.clone()).into()),
        TicketSourceRefusal::Pin(PinAcquireError::InvalidChatId.into()),
    ];
    for admission in [
        LedgerAdmissionError::AlreadyRegistered,
        LedgerAdmissionError::Sealed,
        LedgerAdmissionError::Unprobed,
        LedgerAdmissionError::NotInstalled,
        LedgerAdmissionError::CheckoutBusy,
    ] {
        refusals.extend(refusals_with_admission(admission));
    }
    refusals
}

#[tokio::test]
async fn a_ticket_source_refusal_is_not_found_only_for_an_unknown_or_retired_admission() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let key = store.register_chat_key(BLOCKED).unwrap();
            std::fs::write(root.path().join(BLOCKED), b"synthetic").unwrap();
            let Err(PinAcquireError::ProbeFailed(failure)) =
                store.probe_existing_pinned(&key).await
            else {
                panic!("a file at the chat directory must fail the probe");
            };

            let mut misclassified = Vec::new();
            for refusal in refusals_with_admission(LedgerAdmissionError::UnknownChat)
                .into_iter()
                .chain(refusals_with_admission(LedgerAdmissionError::Retired))
            {
                let shape = format!("{refusal:?}");
                let error = ticket_source_error(refusal);
                let not_found = as_domain_error(error.as_ref()).is_some_and(|domain| {
                    domain.code == ErrorCode::SESSION_NOT_FOUND
                        && domain.message == "Session not found"
                        && domain.status == 404
                        && !domain.retryable
                });
                if !not_found {
                    misclassified.push(format!("not found: {shape}"));
                }
            }
            for (refusal, unmapped) in refusals_passed_through(&failure)
                .into_iter()
                .zip(refusals_passed_through(&failure))
            {
                let shape = format!("{refusal:?}");
                let error = ticket_source_error(refusal);
                let unmapped: Box<dyn std::error::Error> = unmapped.into();
                if format!("{error:?}") != format!("{unmapped:?}") {
                    misclassified.push(format!("passed through: {shape}"));
                }
            }
            assert_eq!(misclassified, Vec::<String>::new());

            TranscriptLedgerService::new(store, Default::default())
                .drain_managed_for_shutdown()
                .await
                .unwrap();
        })
        .await;
}
