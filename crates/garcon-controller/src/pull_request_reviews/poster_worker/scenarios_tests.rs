//! Scenario tests for posting reviews: claims, executor preflight, unknown
//! outcomes, and actor changes.

use std::{rc::Rc, time::Duration};

use garcon_base::tracked_tasks::TrackedTasks;
use garcon_contract::{
    gh::{
        GhActorIdentity, PullRequestCommentMinimized, PullRequestCommentRef,
        PullRequestMarkedComment, PullRequestReviewTarget, PullRequestState,
    },
    git_error::{GitServiceError, GitServiceErrorCode as Code},
    pull_request_reviews::{
        PullRequestReviewNewChatTarget, PullRequestReviewPost, PullRequestReviewPostStatus as Post,
        PullRequestReviewRunState as State, PullRequestReviewTrigger,
    },
};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome},
    resources::ExecutorResult,
};
use garcon_js::{Number, OptionalNullable, clock::ManualClock};
use garcon_stores::pull_request_reviews::store::{
    PullRequestReviewStore, RunPayload, StoredRun, StoredRunDetail,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::super::{
    GhServiceSource,
    scanner_worker::{PullRequestReviewScanner, PullRequestReviewScannerDeps},
    service_worker::{PullRequestReviewRepositories, PullRequestReviewRepositoriesDeps},
    storage::ReviewStorage,
    test_support::*,
};
use super::{NormalPayload, PostAuthority, PullRequestReviewPoster};

const HOST: &str = "github.invalid";
const REPOSITORY: &str = "repository";
const RUN: &str = "run";
const OTHER_RUN: &str = "other-run";
const COMMENT_URL: &str = "https://github.invalid/new";
const EXISTING_URL: &str = "https://github.invalid/existing";
const MARCH: i64 = 1_772_323_200_000;

fn unused<Request, T>() -> Answer<Request, T> {
    Box::new(|_| panic!("unexpected GitHub call"))
}

fn stored_run(id: &str) -> StoredRun {
    StoredRun {
        id: id.into(),
        repository_id: REPOSITORY.into(),
        number: Number(7.0),
        head_sha: HEAD.into(),
        state: State::Completed,
        created_at: String::new(),
        payload: RunPayload {
            title: "Synthetic change".into(),
            reviewed_sha: Some(HEAD.into()),
            trigger: PullRequestReviewTrigger::Manual,
            message: None,
            chat_id: Some("chat".into()),
            turn_id: Some("turn".into()),
            started_at: Some(String::new()),
            finished_at: Some(String::new()),
            post: PullRequestReviewPost {
                actor: None,
                status: Post::None,
                comment_url: None,
                posted_at: None,
                abandoned_at: None,
                message: None,
            },
            chat_archived: false,
        },
    }
}

struct Fixture {
    store: Rc<ReviewStorage>,
    poster: Rc<PullRequestReviewPoster>,
    gh: Rc<Gh>,
    repositories: PullRequestReviewRepositories,
    _root: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        Self::seed(root.path());
        let store = ReviewStorage::open(root.path(), MARCH).await.unwrap();
        let gh = Rc::new(Gh::new(
            unused(),
            resolve(review_target(
                PullRequestState::Open,
                HEAD,
                actor_a(),
                Vec::new(),
            )),
            resolve(created_comment()),
            resolve(PullRequestCommentMinimized { minimized: true }),
        ));
        let clock = Rc::new(ManualClock::new(MARCH));
        let executors = Rc::new(Executors(gh.clone()));
        let poster = Rc::new(PullRequestReviewPoster::new(
            store.clone(),
            executors.clone(),
            clock.clone(),
        ));
        let scanner = Rc::new(PullRequestReviewScanner::new(
            PullRequestReviewScannerDeps {
                store: store.clone(),
                executors: executors.clone(),
                pump: Rc::new(|| {}),
                archive: Archive::new(),
                clock: clock.clone(),
                tasks: TrackedTasks::default(),
            },
        ));
        let repositories = PullRequestReviewRepositories::new(PullRequestReviewRepositoriesDeps {
            store: store.clone(),
            executors,
            host: Host::new(),
            scanner,
            poster: poster.clone(),
            retain_executor_references: None,
            clock,
        });
        Self {
            store,
            poster,
            gh,
            repositories,
            _root: root,
        }
    }

    fn seed(workspace: &std::path::Path) {
        let store = PullRequestReviewStore::open(workspace).unwrap();
        store
            .insert_repository(
                &stored_repository(
                    REPOSITORY,
                    "acme/app",
                    "https://github.invalid/acme/app",
                    "/work/app",
                    &json!({}),
                ),
                &scan(None),
                &[],
            )
            .unwrap();
        store.insert_run(&stored_run(RUN)).unwrap();
        store
            .update_run(RUN, Some, Some(Some(&format!("Reviewed commit: {HEAD}"))))
            .unwrap();
    }

    async fn detail(&self) -> StoredRunDetail {
        read(&self.store, |store| store.get_run(RUN)).await.unwrap()
    }

    async fn post(&self) -> PullRequestReviewPost {
        self.detail().await.run.payload.post
    }

    async fn write<T: Send + 'static>(
        &self,
        write: impl FnOnce(&PullRequestReviewStore) -> ExecutorResult<T> + Send + 'static,
    ) -> T {
        self.store
            .db()
            .reserve_settlement(NormalPayload::Small)
            .await
            .unwrap()
            .write(write)
            .unwrap()
            .await
            .unwrap()
    }

    async fn edit(&self, change: impl FnOnce(&mut StoredRun) + Send + 'static) {
        self.write(move |store| {
            store.update_run(
                RUN,
                |mut run| {
                    change(&mut run);
                    Some(run)
                },
                None,
            )
        })
        .await;
    }

    async fn assert_post(&self, status: Post) {
        let actual = self.post().await;
        assert_eq!(actual.status, status);
        assert_eq!(actual.actor, Some(actor_a()));
    }

    async fn assert_locked(&self) {
        assert_error(
            self.repositories.remove(&authority(), REPOSITORY).await,
            "unconfirmed post",
        );
    }

    async fn lose_reply(&self) {
        self.gh.create.once(reject(GitServiceError::new(
            Code::GIT_MUTATION_OUTCOME_UNKNOWN,
            "Reply lost",
        )));
        self.poster.post(None, RUN).await.unwrap();
        self.assert_post(Post::Unknown).await;
    }
}

fn authority() -> PostAuthority {
    PostAuthority {
        signal: CancellationToken::new(),
        assert_current: Rc::new(|| Ok(())),
    }
}

async fn read<T: Send + 'static>(
    storage: &ReviewStorage,
    read: impl FnOnce(&PullRequestReviewStore) -> ExecutorResult<T> + Send + 'static,
) -> T {
    storage
        .db()
        .reserve_settlement(NormalPayload::Small)
        .await
        .unwrap()
        .read(read)
        .unwrap()
        .await
        .unwrap()
}

fn actor_a() -> GhActorIdentity {
    actor("actor-a", "viewer")
}

fn actor_b() -> GhActorIdentity {
    actor("actor-b", "other")
}

fn created_comment() -> PullRequestCommentRef {
    PullRequestCommentRef {
        id: "new".into(),
        url: COMMENT_URL.into(),
    }
}

fn review_target(
    state: PullRequestState,
    head: &str,
    viewer: GhActorIdentity,
    marked_comments: Vec<PullRequestMarkedComment>,
) -> PullRequestReviewTarget {
    PullRequestReviewTarget {
        repository: identity(HOST, "acme/app"),
        viewer,
        number: Number(7.0),
        state,
        head_ref_oid: head.into(),
        marked_comments,
    }
}

fn comment(id: &str, sha: &str, url: &str, author: GhActorIdentity) -> PullRequestMarkedComment {
    PullRequestMarkedComment {
        comment: PullRequestCommentRef {
            id: id.into(),
            url: url.into(),
        },
        marker: format!("<!-- garcon-review acme/app#7 {sha} -->"),
        is_minimized: false,
        author: Some(author),
    }
}

fn assert_error<T>(result: ExecutorResult<T>, expected: &str) {
    let failure = result.err().expect("the post must be rejected").to_string();
    assert!(
        failure.contains(expected),
        "expected {expected:?} in {failure:?}"
    );
}

async fn entered<T>(pending: &Deferred<T>) {
    tokio::time::timeout(Duration::from_secs(5), pending.started())
        .await
        .unwrap();
}

#[tokio::test]
async fn holds_the_post_claim_while_waiting_for_executor_lookup() {
    struct HeldExecutor {
        gate: Rc<Gate>,
        service: Rc<Gh>,
    }

    #[async_trait::async_trait(?Send)]
    impl GhServiceSource for HeldExecutor {
        async fn gh(
            &self,
            _: &str,
        ) -> ExecutorResult<Rc<dyn garcon_interface::git::ExecutionGhService>> {
            self.gate.enter().await;
            Ok(self.service.clone())
        }
    }

    on_local_set(async {
        let fixture = Fixture::new().await;
        let gate = Gate::new();
        let poster = Rc::new(PullRequestReviewPoster::new(
            fixture.store.clone(),
            Rc::new(HeldExecutor {
                gate: gate.clone(),
                service: fixture.gh.clone(),
            }),
            Rc::new(ManualClock::new(MARCH)),
        ));
        let post = tokio::task::spawn_local({
            let poster = poster.clone();
            async move { poster.post(None, RUN).await }
        });
        tokio::time::timeout(Duration::from_secs(5), gate.started())
            .await
            .unwrap();
        assert!(poster.is_posting_repository(REPOSITORY));
        assert_eq!(fixture.gh.target.calls.get(), 0);
        gate.release();
        post.await.unwrap().unwrap();
        assert_eq!(fixture.post().await.status, Post::Posted);
    })
    .await;
}

#[tokio::test]
async fn does_not_post_head_a_when_head_b_is_scanned_during_the_executor_actor_preflight() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        let (answer, pending) = deferred();
        fixture.gh.create.once(answer);
        let job = tokio::task::spawn_local({
            let poster = fixture.poster.clone();
            async move { poster.post(None, RUN).await }
        });
        entered(&pending).await;
        {
            let requests = fixture.gh.create.requests.borrow();
            assert_eq!(requests[0].actor, actor_a());
            assert_eq!(requests[0].expected.head_ref_oid, HEAD);
        }
        fixture.edit(|run| run.state = State::Outdated).await;
        pending.release(Err(GitServiceError::new(
            Code::GH_STALE_PULL_REQUEST,
            "Pull request head changed",
        )
        .into()));
        job.await.unwrap().unwrap();
        assert_eq!(fixture.detail().await.run.state, State::Outdated);
        assert_eq!(fixture.post().await.status, Post::Stale);
        assert!(!read(&fixture.store, |store| store.has_unknown_post(REPOSITORY)).await);
    })
    .await;
}

#[tokio::test]
async fn retains_a_delivered_comment_after_a_network_error_and_reconciles_after_push_and_closure() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        let delivered = Rc::new(std::cell::RefCell::new(Vec::new()));
        fixture.gh.create.once({
            let delivered = delivered.clone();
            move |request| {
                delivered.borrow_mut().push(request.body);
                Box::pin(async {
                    Err(GitServiceError::new(
                        Code::GIT_MUTATION_OUTCOME_UNKNOWN,
                        "Post: connection reset by peer",
                    )
                    .into())
                })
            }
        });
        fixture.poster.post(None, RUN).await.unwrap();
        fixture.assert_post(Post::Unknown).await;
        fixture.assert_locked().await;
        fixture.edit(|run| run.state = State::Outdated).await;
        fixture.gh.target.once(resolve(review_target(
            PullRequestState::Closed,
            NEXT_HEAD,
            actor_a(),
            vec![comment("new", HEAD, COMMENT_URL, actor_a())],
        )));
        fixture.poster.post(None, RUN).await.unwrap();
        assert_eq!(fixture.detail().await.run.state, State::Outdated);
        fixture.assert_post(Post::Posted).await;
        assert_eq!(fixture.gh.create.calls.get(), 1);
        assert_eq!(delivered.borrow().len(), 1);
        assert!(
            delivered.borrow()[0].contains(&format!("<!-- garcon-review acme/app#7 {HEAD} -->"))
        );
    })
    .await;
}

#[tokio::test]
async fn records_a_definite_http_rejection_as_failed_and_allows_disconnecting() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        fixture.gh.create.once(reject(GitServiceError::new(
            Code::GH_MUTATION_REJECTED,
            "gh: Resource not accessible by integration (HTTP 403)",
        )));
        fixture.poster.post(None, RUN).await.unwrap();
        fixture.assert_post(Post::Failed).await;
        assert_eq!(fixture.gh.create.calls.get(), 1);
        fixture
            .repositories
            .remove(&authority(), REPOSITORY)
            .await
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn preserves_the_executors_delivery_outcome_when_posting() {
    on_local_set(async {
        for outcome in [
            AgentDeliveryOutcome::NotDispatched,
            AgentDeliveryOutcome::Rejected,
            AgentDeliveryOutcome::Unknown,
        ] {
            let fixture = Fixture::new().await;
            fixture.gh.create.once(reject(AgentCallError::new(
                outcome,
                "Executor delivery failed",
            )));
            fixture.poster.post(None, RUN).await.unwrap();
            assert_eq!(fixture.gh.create.calls.get(), 1);
            if outcome == AgentDeliveryOutcome::Unknown {
                fixture.assert_post(Post::Unknown).await;
                fixture.assert_locked().await;
            } else {
                fixture.assert_post(Post::Failed).await;
                fixture
                    .repositories
                    .remove(&authority(), REPOSITORY)
                    .await
                    .unwrap();
            }
        }
    })
    .await;
}

#[tokio::test]
async fn does_not_lock_the_connection_when_runtime_preflight_rejects_a_missing_checkout_or_invalid_comment()
 {
    on_local_set(async {
        for (code, message) in [
            (Code::GIT_NOT_REPO, "Missing checkout"),
            (Code::GIT_INVALID_INPUT, "Invalid comment"),
        ] {
            let fixture = Fixture::new().await;
            if code == Code::GIT_INVALID_INPUT {
                fixture
                    .write(|store| {
                        store.update_run(
                            RUN,
                            Some,
                            Some(Some(&format!("Reviewed commit: {HEAD}\n\0"))),
                        )
                    })
                    .await;
            }
            fixture
                .gh
                .create
                .once(reject(GitServiceError::new(code, message)));
            fixture.poster.post(None, RUN).await.unwrap();
            assert_eq!(fixture.post().await.status, Post::Failed);
            assert_eq!(fixture.gh.create.calls.get(), 1);
            fixture
                .repositories
                .remove(&authority(), REPOSITORY)
                .await
                .unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn preserves_an_earlier_unknown_outcome_when_the_recovery_read_is_rejected() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        fixture.lose_reply().await;
        fixture
            .gh
            .target
            .once(reject(GitServiceError::new(Code::GH_FORBIDDEN, "HTTP 403")));
        fixture.poster.post(None, RUN).await.unwrap();
        fixture.assert_post(Post::Unknown).await;
        assert_eq!(fixture.gh.create.calls.get(), 1);
    })
    .await;
}

#[tokio::test]
async fn explicitly_abandons_an_unresolved_post_without_resending_or_deleting_its_audit() {
    on_local_set(async {
        for deleted in [false, true] {
            let fixture = Fixture::new().await;
            fixture.lose_reply().await;
            if deleted {
                fixture.gh.target.once(reject(GitServiceError::new(
                    Code::GH_NOT_FOUND,
                    "Deleted PR",
                )));
            } else {
                fixture.gh.target.once(resolve(review_target(
                    PullRequestState::Open,
                    HEAD,
                    actor_a(),
                    vec![comment("other", HEAD, "", actor_b())],
                )));
            }
            fixture.poster.post(None, RUN).await.unwrap();
            fixture.assert_locked().await;
            fixture.poster.abandon(&authority(), RUN).await.unwrap();
            fixture.assert_post(Post::Abandoned).await;
            assert_eq!(
                fixture.post().await.abandoned_at.as_deref(),
                Some("2026-03-01T00:00:00.000Z")
            );
            assert!(fixture.detail().await.review.unwrap().contains(HEAD));
            assert!(
                read(&fixture.store, |store| store.recovery_runs(None))
                    .await
                    .runs
                    .is_empty()
            );
            assert_error(fixture.poster.post(None, RUN).await, "abandoned");
            assert_eq!(fixture.gh.create.calls.get(), 1);
            fixture
                .repositories
                .remove(&authority(), REPOSITORY)
                .await
                .unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn cannot_abandon_a_post_while_its_executor_call_is_in_flight() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        let (answer, pending) = deferred();
        fixture.gh.create.once(answer);
        let job = tokio::task::spawn_local({
            let poster = fixture.poster.clone();
            async move { poster.post(None, RUN).await }
        });
        entered(&pending).await;
        assert_error(
            fixture.poster.abandon(&authority(), RUN).await,
            "being posted",
        );
        pending.release(scoped(created_comment()));
        job.await.unwrap().unwrap();
        fixture.assert_post(Post::Posted).await;
        assert_error(
            fixture.poster.abandon(&authority(), RUN).await,
            "unresolved",
        );
    })
    .await;
}

#[tokio::test]
async fn coordinates_connections_on_different_executors_for_each_host() {
    on_local_set(async {
        for host in [HOST, "enterprise.invalid"] {
            let fixture = Fixture::new().await;
            let mut other = stored_repository(
                "other-repository",
                "acme/app",
                &format!("https://{host}/acme/app"),
                "/work/app",
                &json!({}),
            );
            let PullRequestReviewNewChatTarget::NewChat(target) = &mut other.input.target;
            target.executor_id = OptionalNullable::some(REMOTE.into());
            let original = fixture.detail().await;
            let other_run = StoredRun {
                id: OTHER_RUN.into(),
                repository_id: other.id.clone(),
                ..original.run
            };
            fixture
                .write(move |store| {
                    store.insert_repository(&other, &scan(None), &[])?;
                    store.insert_run(&other_run)?;
                    store.update_run(OTHER_RUN, Some, Some(original.review.as_deref()))
                })
                .await;
            fixture.gh.target.always(|request| {
                Box::pin(async move {
                    let mut target =
                        review_target(PullRequestState::Open, HEAD, actor_a(), Vec::new());
                    target.repository = request.repository;
                    scoped(target)
                })
            });
            let (answer, first_pending) = deferred();
            fixture.gh.create.once(answer);
            let first = tokio::task::spawn_local({
                let poster = fixture.poster.clone();
                async move { poster.post(None, RUN).await }
            });
            entered(&first_pending).await;
            let expected = if host == HOST {
                assert_error(
                    fixture.poster.post(None, OTHER_RUN).await,
                    "already being posted",
                );
                1
            } else {
                let (answer, second_pending) = deferred();
                fixture.gh.create.once(answer);
                let second = tokio::task::spawn_local({
                    let poster = fixture.poster.clone();
                    async move { poster.post(None, OTHER_RUN).await }
                });
                entered(&second_pending).await;
                assert_eq!(fixture.gh.create.calls.get(), 2);
                second_pending.release(scoped(created_comment()));
                second.await.unwrap().unwrap();
                2
            };
            assert_eq!(fixture.gh.create.calls.get(), expected);
            first_pending.release(scoped(created_comment()));
            first.await.unwrap().unwrap();
            let mut target = review_target(
                PullRequestState::Open,
                HEAD,
                actor_a(),
                vec![comment("new", HEAD, COMMENT_URL, actor_a())],
            );
            target.repository.host = host.into();
            fixture.gh.target.once(resolve(target));
            fixture.poster.post(None, OTHER_RUN).await.unwrap();
            assert_eq!(
                read(&fixture.store, |store| store.get_run(OTHER_RUN))
                    .await
                    .unwrap()
                    .run
                    .payload
                    .post
                    .status,
                Post::Posted
            );
            assert_eq!(fixture.gh.create.calls.get(), expected);
        }
    })
    .await;
}

#[tokio::test]
async fn does_not_overwrite_durable_admission_when_the_executor_returns_an_unclassified_failure() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        fixture
            .gh
            .create
            .once(reject(std::io::Error::other("The executor reply was lost")));
        fixture.poster.post(None, RUN).await.unwrap();
        fixture.assert_post(Post::Unknown).await;
        fixture.assert_locked().await;
    })
    .await;
}

#[tokio::test]
async fn does_not_publish_a_delayed_target_after_a_newer_scan_invalidates_the_review() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        let (answer, pending) = deferred();
        fixture.gh.target.once(answer);
        let job = tokio::task::spawn_local({
            let poster = fixture.poster.clone();
            async move { poster.post(None, RUN).await }
        });
        entered(&pending).await;
        fixture.edit(|run| run.state = State::Outdated).await;
        pending.release(scoped(review_target(
            PullRequestState::Open,
            HEAD,
            actor_a(),
            Vec::new(),
        )));
        job.await.unwrap().unwrap();
        assert_eq!(fixture.gh.create.calls.get(), 0);
        assert_eq!(fixture.detail().await.run.state, State::Outdated);
    })
    .await;
}

#[tokio::test]
async fn reconciles_an_unknown_post_after_the_pull_request_moves_to_another_head_or_closes() {
    on_local_set(async {
        for state in [PullRequestState::Open, PullRequestState::Closed] {
            let fixture = Fixture::new().await;
            fixture.lose_reply().await;
            fixture.edit(|run| run.state = State::Outdated).await;
            fixture.gh.target.once(resolve(review_target(
                state,
                NEXT_HEAD,
                actor_a(),
                vec![comment("already-posted", HEAD, EXISTING_URL, actor_a())],
            )));
            fixture.poster.post(None, RUN).await.unwrap();
            assert_eq!(fixture.gh.create.calls.get(), 1);
            assert_eq!(fixture.detail().await.run.state, State::Outdated);
            fixture.assert_post(Post::Posted).await;
            assert_eq!(
                fixture.post().await.comment_url.as_deref(),
                Some(EXISTING_URL)
            );
        }
    })
    .await;
}

#[tokio::test]
async fn retries_throw_or_false_minimization_without_posting_a_second_comment() {
    on_local_set(async {
        for throws in [false, true] {
            let fixture = Fixture::new().await;
            let older = comment("old", NEXT_HEAD, "", actor_a());
            let newer_sha = "c".repeat(40);
            fixture.gh.target.always(resolve(review_target(
                PullRequestState::Open,
                HEAD,
                actor_a(),
                vec![older.clone()],
            )));
            if throws {
                fixture
                    .gh
                    .minimize
                    .once(reject(std::io::Error::other("Temporary failure")));
            } else {
                fixture
                    .gh
                    .minimize
                    .once(resolve(PullRequestCommentMinimized { minimized: false }));
            }
            fixture.poster.post(None, RUN).await.unwrap();
            assert_eq!(fixture.post().await.status, Post::Posted);
            assert!(fixture.post().await.message.unwrap().contains("older"));
            fixture.gh.target.once(resolve(review_target(
                PullRequestState::Open,
                HEAD,
                actor_a(),
                vec![
                    older,
                    comment("new", HEAD, COMMENT_URL, actor_a()),
                    comment("later", &newer_sha, "", actor_a()),
                ],
            )));
            fixture.poster.post(None, RUN).await.unwrap();
            assert_eq!(fixture.gh.create.calls.get(), 1);
            assert_eq!(fixture.gh.minimize.calls.get(), 2);
            assert_eq!(fixture.post().await.status, Post::Posted);
            assert!(fixture.post().await.message.is_none());
        }
    })
    .await;
}

#[tokio::test]
async fn keeps_cleanup_failure_visible_if_the_posted_marker_disappears() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        fixture
            .edit(|run| {
                run.payload.post.status = Post::Posted;
                run.payload.post.comment_url = Some(COMMENT_URL.into());
                run.payload.post.posted_at = Some(String::new());
                run.payload.post.message = Some("Older comments need cleanup.".into());
            })
            .await;
        fixture.gh.target.once(resolve(review_target(
            PullRequestState::Open,
            HEAD,
            actor_a(),
            vec![comment("later", NEXT_HEAD, "", actor_a())],
        )));
        fixture.poster.post(None, RUN).await.unwrap();
        assert_eq!(fixture.post().await.status, Post::Posted);
        assert!(
            fixture
                .post()
                .await
                .message
                .unwrap()
                .contains("could not be found")
        );
        assert_eq!(fixture.gh.create.calls.get(), 0);
        assert_eq!(fixture.gh.minimize.calls.get(), 0);
    })
    .await;
}

#[tokio::test]
async fn keeps_unknown_or_posted_recovery_visible_beyond_the_recent_run_limit() {
    on_local_set(async {
        for status in [Post::Unknown, Post::Posted] {
            let fixture = Fixture::new().await;
            let run = fixture.detail().await.run;
            fixture
                .edit(move |run| {
                    run.payload.post.status = status;
                    run.payload.post.message = Some("Needs recovery".into());
                })
                .await;
            fixture
                .write(move |store| {
                    for index in 1..=2 {
                        store.insert_run(&StoredRun {
                            id: format!("newer-{index}"),
                            created_at: format!("2026-03-0{index}T00:00:00Z"),
                            ..run.clone()
                        })?;
                    }
                    Ok(())
                })
                .await;
            let recent = || {
                read(&fixture.store, |store| {
                    Ok(store
                        .recent_runs(2)?
                        .into_iter()
                        .map(|run| run.id)
                        .collect::<Vec<_>>())
                })
            };
            assert_eq!(recent().await, [RUN, "newer-2"]);
            fixture
                .edit(|run| {
                    run.payload.post.status = Post::Posted;
                    run.payload.post.message = None;
                })
                .await;
            assert_eq!(recent().await, ["newer-2", "newer-1"]);
        }
    })
    .await;
}

#[tokio::test]
async fn persists_the_posting_actor_before_dispatching_a_comment() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        fixture.gh.create.once({
            let store = fixture.store.clone();
            move |request| {
                let store = store.clone();
                Box::pin(async move {
                    let previous = read(&store, |store| store.get_run(RUN))
                        .await
                        .unwrap()
                        .run
                        .payload
                        .post;
                    assert_eq!(previous.status, Post::Unknown);
                    assert_eq!(previous.actor, Some(actor_a()));
                    assert_eq!(request.repository, identity(HOST, "acme/app"));
                    assert_eq!(request.actor, actor_a());
                    assert_eq!(
                        request.expected.state,
                        garcon_contract::gh::PullRequestReviewState::Open
                    );
                    assert_eq!(request.expected.head_ref_oid, HEAD);
                    scoped(created_comment())
                })
            }
        });
        fixture.poster.post(None, RUN).await.unwrap();
        fixture.assert_post(Post::Posted).await;
    })
    .await;
}

#[tokio::test]
async fn does_not_resend_an_unknown_post_after_switching_github_accounts() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        fixture.lose_reply().await;
        fixture.gh.target.once(resolve(review_target(
            PullRequestState::Open,
            HEAD,
            actor_b(),
            Vec::new(),
        )));
        fixture.poster.post(None, RUN).await.unwrap();
        assert_eq!(fixture.gh.create.calls.get(), 1);
        fixture.assert_post(Post::Unknown).await;
        assert!(fixture.post().await.message.unwrap().contains("viewer"));
    })
    .await;
}

#[tokio::test]
async fn recovers_the_attempted_actor_marker_under_a_different_viewer_without_mutating_comments() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        fixture.lose_reply().await;
        fixture.gh.target.once(resolve(review_target(
            PullRequestState::Closed,
            HEAD,
            actor_b(),
            vec![
                comment("older", NEXT_HEAD, "", actor_a()),
                comment("new", HEAD, EXISTING_URL, actor_a()),
            ],
        )));
        fixture.poster.post(None, RUN).await.unwrap();
        assert_eq!(fixture.gh.create.calls.get(), 1);
        assert_eq!(fixture.gh.minimize.calls.get(), 0);
        fixture.assert_post(Post::Posted).await;
        assert_eq!(
            fixture.post().await.comment_url.as_deref(),
            Some(EXISTING_URL)
        );
        assert!(fixture.post().await.message.unwrap().contains("viewer"));
    })
    .await;
}

#[tokio::test]
async fn does_not_resend_an_unknown_attempt_when_its_marker_appears_under_another_actor() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        fixture.gh.create.once(reject(GitServiceError::new(
            Code::GIT_MUTATION_OUTCOME_UNKNOWN,
            "Author changed after preflight",
        )));
        fixture.poster.post(None, RUN).await.unwrap();
        fixture.gh.target.once(resolve(review_target(
            PullRequestState::Open,
            HEAD,
            actor_a(),
            vec![comment("new", HEAD, EXISTING_URL, actor_b())],
        )));
        fixture.poster.post(None, RUN).await.unwrap();
        assert_eq!(fixture.gh.create.calls.get(), 1);
        assert_eq!(fixture.gh.minimize.calls.get(), 0);
        fixture.assert_post(Post::Unknown).await;
        assert!(
            fixture
                .post()
                .await
                .message
                .unwrap()
                .contains("another author")
        );
    })
    .await;
}
