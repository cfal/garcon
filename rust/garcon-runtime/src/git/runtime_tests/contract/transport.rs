use garcon_contract::git::PushOptions;

use super::*;

struct RemoteFixture {
    fixture: Fixture,
    remote: GitFixture,
}

impl RemoteFixture {
    async fn new() -> Self {
        let fixture = Fixture::new().await;
        let remote = GitFixture::empty();
        remote.run(&["init", "--bare", "-b", "main"]).await;
        fixture
            .repo
            .run(&["remote", "add", "origin", remote.path().to_str().unwrap()])
            .await;
        fixture
            .repo
            .run(&["push", "--set-upstream", "origin", "main"])
            .await;
        Self { fixture, remote }
    }

    async fn push_incoming(&self) {
        let peer = GitFixture::empty();
        self.remote
            .run(&[
                "clone",
                self.remote.path().to_str().unwrap(),
                peer.path().to_str().unwrap(),
            ])
            .await;
        peer.run(&["config", "user.name", "Synthetic Peer"]).await;
        peer.run(&["config", "user.email", "peer@example.invalid"])
            .await;
        fs::write(peer.path().join("incoming.txt"), "incoming\n")
            .await
            .unwrap();
        peer.run(&["add", "incoming.txt"]).await;
        peer.run(&["commit", "-m", "incoming"]).await;
        peer.run(&["push"]).await;
    }

    async fn push(&self, selected: Option<(&str, &str)>) -> ExecutorResult<GitMutationResult> {
        self.fixture
            .git
            .push(
                PushOptions {
                    project_path: self.fixture.project().into(),
                    remote: selected.map(|(remote, _)| remote.into()),
                    remote_branch: selected.map(|(_, branch)| branch.into()),
                },
                None,
            )
            .await
            .map(|response| response.result)
    }
}

#[tokio::test]
async fn fetch_updates_remote_refs_without_changing_the_working_tree() {
    LocalSet::new()
        .run_until(async {
            let repo = RemoteFixture::new().await;
            repo.push_incoming().await;
            let fixture = &repo.fixture;
            fixture
                .git
                .fetch(fixture.project_options(), None)
                .await
                .unwrap();
            assert_eq!(
                fixture
                    .repo
                    .run(&["rev-list", "--count", "HEAD..origin/main"])
                    .await,
                "1\n"
            );
            assert!(
                !fs::try_exists(fixture.repo.path().join("incoming.txt"))
                    .await
                    .unwrap()
            );
        })
        .await;
}

#[tokio::test]
async fn pull_applies_incoming_commits_to_the_working_tree() {
    LocalSet::new()
        .run_until(async {
            let repo = RemoteFixture::new().await;
            repo.push_incoming().await;
            let fixture = &repo.fixture;
            fixture
                .git
                .pull(fixture.project_options(), None)
                .await
                .unwrap();
            assert_eq!(fixture.read("incoming.txt").await, "incoming\n");
        })
        .await;
}

#[tokio::test]
async fn push_publishes_local_commits_to_the_remote() {
    LocalSet::new()
        .run_until(async {
            let repo = RemoteFixture::new().await;
            repo.fixture.put("outgoing.txt", "outgoing\n").await;
            repo.fixture.commit("outgoing.txt", "outgoing").await;
            assert!(repo.push(None).await.unwrap().success);
            assert_eq!(
                repo.remote.run(&["show", "main:outgoing.txt"]).await,
                "outgoing\n"
            );
        })
        .await;
}

#[tokio::test]
async fn refuses_a_workbench_push_after_checkout_without_updating_the_remote() {
    LocalSet::new()
        .run_until(async {
            let repo = RemoteFixture::new().await;
            let refs = repo.remote.run(&["show-ref"]).await;
            repo.fixture.repo.run(&["checkout", "-b", "next"]).await;
            repo.fixture
                .repo
                .run(&["commit", "--allow-empty", "-m", "on next"])
                .await;
            expect_service_error(
                repo.push(Some(("origin", "main"))).await,
                Code::GIT_INVALID_INPUT,
            );
            assert_eq!(repo.remote.run(&["show-ref"]).await, refs);
        })
        .await;
}
