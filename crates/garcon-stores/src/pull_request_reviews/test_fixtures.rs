use garcon_contract::{
    gh::PullRequestSummary,
    pull_request_reviews::{
        DEFAULT_PULL_REQUEST_REVIEW_SETTINGS, PullRequestReviewRepositoryInput,
        PullRequestReviewScan, PullRequestReviewScanStatus,
    },
};
use serde_json::json;

use super::store::StoredRepository;

pub(crate) const NOW: i64 = 1_900_000_000_000;
const AT: &str = "2030-01-01T00:00:00.000Z";

pub(crate) fn repository(id: &str) -> StoredRepository {
    StoredRepository {
        id: id.to_owned(),
        input: PullRequestReviewRepositoryInput {
            settings: DEFAULT_PULL_REQUEST_REVIEW_SETTINGS,
            target: serde_json::from_value(json!({
                "type": "new-chat", "agentId": "shell", "projectPath": "/work/app", "model": "sh",
                "permissionMode": "default", "thinkingMode": "none", "agentSettingsById": {},
                "tags": [], "preambleChoice": {"mode": "defaults"}
            }))
            .unwrap(),
        },
        name_with_owner: format!("acme/{id}"),
        url: format!("https://github.com/acme/{id}"),
        viewer_login: None,
        created_at: AT.to_owned(),
        updated_at: AT.to_owned(),
    }
}

pub(crate) fn pending_scan() -> PullRequestReviewScan {
    PullRequestReviewScan {
        status: PullRequestReviewScanStatus::Pending,
        scanned_at: None,
        message: None,
    }
}

pub(crate) fn pull(number: u64, head: &str) -> PullRequestSummary {
    serde_json::from_value(json!({
        "number": number, "title": "Synthetic change", "state": "open",
        "isDraft": false, "author": "contributor", "headRefName": "change", "baseRefName": "main",
        "additions": 1, "deletions": 0, "changedFiles": 1, "createdAt": AT, "updatedAt": AT,
        "url": format!("https://github.com/acme/repo/pull/{number}"), "reviewDecision": null,
        "checksState": "none", "headRefOid": head, "isCrossRepository": false,
        "authorAssociation": "member", "authorIsBot": false, "authoredByViewer": false,
        "labels": [], "reviewRequest": null
    }))
    .unwrap()
}
