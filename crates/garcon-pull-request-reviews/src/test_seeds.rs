use std::path::Path;

use garcon_contract::{
    gh::PullRequestSummary,
    pull_request_reviews::{
        DEFAULT_PULL_REQUEST_REVIEW_SETTINGS, PullRequestReviewRunState, PullRequestReviewScan,
        PullRequestReviewScanStatus,
    },
};
use garcon_js::Number;
use garcon_stores::pull_request_reviews::store::{
    PullRequestReviewStore, StoredRepository, StoredRun,
};
use serde_json::{Value, json};

pub(crate) const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

pub fn seed_queued_review(workspace: &Path) {
    const AT: &str = "2026-01-01T00:00:00.000Z";
    let store = PullRequestReviewStore::open(workspace).unwrap();
    let repository: StoredRepository = from(json!({
        "id":"repository-1",
        "target":{
            "type":"new-chat","agentId":"claude","projectPath":"/work/app","model":"fixture-model",
            "apiProviderId":null,"modelEndpointId":null,"modelProtocol":null,
            "permissionMode":"plan","thinkingMode":"none","agentSettingsById":{},
            "tags":[],"preambleChoice":{"mode":"defaults"}
        },
        "settings":DEFAULT_PULL_REQUEST_REVIEW_SETTINGS,
        "nameWithOwner":"example/app","url":"https://github.com/example/app","viewerLogin":"viewer",
        "createdAt":AT,"updatedAt":AT,
    }));
    store
        .insert_repository(
            &repository,
            &PullRequestReviewScan {
                status: PullRequestReviewScanStatus::Ok,
                scanned_at: Some(AT.into()),
                message: None,
            },
            &[pull(json!({
                "title":"Change","createdAt":AT,"updatedAt":AT,"checksState":"none",
                "url":"https://github.com/example/app/pull/7","reviewRequest":null
            }))],
        )
        .unwrap();
    store.insert_run(&StoredRun {
        id: "run-1".into(),
        repository_id: repository.id,
        number: Number(7.0),
        head_sha: HEAD.into(),
        state: PullRequestReviewRunState::Queued,
        created_at: AT.into(),
        payload: from(json!({
            "title":"Change","reviewedSha":null,"trigger":"auto","message":null,"chatId":null,
            "turnId":null,"startedAt":null,"finishedAt":null,"chatArchived":false,
            "post":{"actor":null,"status":"none","commentUrl":null,"postedAt":null,"message":null}
        })),
    }).unwrap();
}

pub(crate) fn pull(overrides: Value) -> PullRequestSummary {
    pull_from(overrides)
}

fn pull_from(overrides: Value) -> PullRequestSummary {
    let mut value = json!({
        "number": 7, "title": "Keep queue controls stable", "state": "open", "isDraft": false,
        "author": "author", "headRefName": "feature", "baseRefName": "main", "additions": 10,
        "deletions": 2, "changedFiles": 1, "createdAt": "", "updatedAt": "", "url": "",
        "reviewDecision": null, "checksState": "passing", "headRefOid": HEAD,
        "isCrossRepository": false, "authorAssociation": "member", "authorIsBot": false,
        "authoredByViewer": false, "labels": [], "reviewRequest": "me",
    });
    extend(&mut value, overrides);
    from(value)
}

pub(crate) fn extend(value: &mut Value, overrides: Value) {
    if let (Some(value), Some(overrides)) = (value.as_object_mut(), overrides.as_object()) {
        value.extend(overrides.clone());
    }
}

pub(crate) fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("a fixture is valid")
}
