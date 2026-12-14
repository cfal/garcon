use garcon_interface::domain_error::as_domain_error;
use garcon_ledger::{
    directories::ensure_ledger_root_directory,
    errors::LedgerCodecError,
    store::{InitializeViewInput, ProbeFailure},
};

use super::*;

const CHAT: &str = "1000000000000001";
const BLOCKED: &str = "1000000000000002";

fn refusals_with_admission(admission: LedgerAdmissionError) -> [ViewPresenceRefusal; 3] {
    [
        ViewPresenceRefusal::Key(LedgerKeyError::Admission(admission)),
        ViewPresenceRefusal::Pin(PinAcquireError::Admission(admission)),
        ViewPresenceRefusal::View(CurrentViewError::Admission(admission)),
    ]
}

fn refusals_passed_through(failure: &ProbeFailure) -> Vec<ViewPresenceRefusal> {
    let mut refusals = vec![
        ViewPresenceRefusal::Key(LedgerKeyError::InvalidDirectoryName(
            LedgerCodecError::Type("synthetic".into()),
        )),
        ViewPresenceRefusal::Pin(PinAcquireError::Fenced {
            chat_id: "fenced".into(),
            cause: LedgerAdmissionError::Retired.into(),
        }),
        ViewPresenceRefusal::Pin(PinAcquireError::ProbeFailed(failure.clone())),
        ViewPresenceRefusal::Pin(PinAcquireError::InvalidChatId),
        ViewPresenceRefusal::View(CurrentViewError::InvalidDirectoryName(
            LedgerCodecError::Type("synthetic".into()),
        )),
        ViewPresenceRefusal::View(CurrentViewError::StoreClosed),
        ViewPresenceRefusal::View(CurrentViewError::Fenced {
            chat_id: "fenced".into(),
            cause: LedgerAdmissionError::Sealed.into(),
        }),
    ];
    for admission in [
        LedgerAdmissionError::AlreadyRegistered,
        LedgerAdmissionError::Unprobed,
        LedgerAdmissionError::NotInstalled,
        LedgerAdmissionError::CheckoutBusy,
    ] {
        refusals.extend(refusals_with_admission(admission));
    }
    refusals
}

fn answers(
    error: &(dyn std::error::Error + 'static),
    code: ErrorCode,
    message: &str,
    status: u16,
    retryable: bool,
) -> bool {
    as_domain_error(error).is_some_and(|domain| {
        domain.code == code
            && domain.message == message
            && domain.status == status
            && domain.retryable == retryable
    })
}

#[tokio::test]
async fn ledger_views_probe_without_creating_a_ledger_and_answer_not_found_after_deletion() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let directory = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(&directory, Default::default()).unwrap(),
            );
            let key = store.register_chat_key(CHAT).unwrap();
            let views = LedgerViews(store.clone());

            assert!(!views.has_current_view(CHAT).await.unwrap());
            assert!(!Path::new(&directory).join(CHAT).exists());

            store
                .seed_current_view(
                    &key,
                    InitializeViewInput {
                        view_id: Some(transcript_view_id("details-view").unwrap()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .await
                .unwrap();
            assert!(views.has_current_view(CHAT).await.unwrap());

            store.delete_chat(&key).await.unwrap();
            let error = views.has_current_view(CHAT).await.unwrap_err();
            let domain = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(domain.code, ErrorCode::SESSION_NOT_FOUND);
            assert_eq!(domain.status, 404);
            TranscriptLedgerService::new(store, Default::default())
                .drain_managed_for_shutdown()
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn chat_details_map_a_ledger_view_refusal_by_its_admission_and_pass_the_rest_through() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let directory = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(&directory, Default::default()).unwrap(),
            );
            let key = store.register_chat_key(BLOCKED).unwrap();
            std::fs::write(Path::new(&directory).join(BLOCKED), b"synthetic").unwrap();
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
                let error = chat_details_ledger_error(refusal);
                if !answers(
                    error.as_ref(),
                    ErrorCode::SESSION_NOT_FOUND,
                    "Session not found",
                    404,
                    false,
                ) {
                    misclassified.push(format!("not found: {shape}"));
                }
            }
            for refusal in refusals_with_admission(LedgerAdmissionError::Sealed) {
                let shape = format!("{refusal:?}");
                let error = chat_details_ledger_error(refusal);
                if !answers(
                    error.as_ref(),
                    ErrorCode::SERVER_SHUTTING_DOWN,
                    "Server is shutting down",
                    503,
                    true,
                ) {
                    misclassified.push(format!("shutting down: {shape}"));
                }
            }
            for (refusal, unmapped) in refusals_passed_through(&failure)
                .into_iter()
                .zip(refusals_passed_through(&failure))
            {
                let shape = format!("{refusal:?}");
                let error = chat_details_ledger_error(refusal);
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
