use super::*;

impl Fixture {
    async fn stash(&self, message: &str) {
        self.git
            .create_stash(
                StashCreateOptions {
                    project_path: self.project().into(),
                    message: Some(message.into()),
                    include_untracked: None,
                },
                None,
            )
            .await
            .unwrap();
    }

    async fn stash_changes(&self, message: &str) {
        self.put("example.txt", &format!("{message}\n")).await;
        self.stash(message).await;
    }

    async fn stashes(&self) -> Vec<GitStashEntry> {
        self.git
            .get_stashes(self.project_options(), None)
            .await
            .unwrap()
            .result
            .stashes
    }

    fn stash_target(&self, stash: &GitStashEntry) -> StashRefOptions {
        StashRefOptions {
            project_path: self.project().into(),
            stash_ref: stash.reference.clone(),
            expected_hash: stash.hash.clone(),
        }
    }

    async fn act(
        &self,
        action: StashAction,
        target: StashRefOptions,
    ) -> ExecutorResult<GitMutationResult> {
        match action {
            StashAction::Apply => self.git.apply_stash(target, None).await,
            StashAction::Pop => self.git.pop_stash(target, None).await,
            StashAction::Drop => self.git.drop_stash(target, None).await,
        }
        .map(|response| response.result)
    }
}

#[derive(Clone, Copy)]
enum StashAction {
    Apply,
    Pop,
    Drop,
}

fn hashes(entries: &[GitStashEntry]) -> Vec<&str> {
    entries.iter().map(|entry| entry.hash.as_str()).collect()
}

#[tokio::test]
async fn stash_listings_expose_unique_numeric_refs_that_remain_valid_mutation_targets() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.stash_changes("first stash").await;
            fixture.stash_changes("second stash").await;
            let listed = fixture.stashes().await;
            assert_eq!(
                listed
                    .iter()
                    .map(|stash| (stash.reference.as_str(), stash.index))
                    .collect::<Vec<_>>(),
                [("stash@{0}", Number(0.0)), ("stash@{1}", Number(1.0))],
            );
            for stash in listed.iter().rev() {
                assert!(
                    fixture
                        .act(StashAction::Drop, fixture.stash_target(stash))
                        .await
                        .unwrap()
                        .success
                );
            }
            assert!(fixture.stashes().await.is_empty());
        })
        .await;
}

#[tokio::test]
async fn stash_conflicts_retain_the_stash_until_explicit_resolution_and_removal() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let file = "example.txt";
            fixture.put(file, "stashed\n").await;
            fixture.stash("retained conflict").await;
            let listed = fixture.stashes().await;
            assert_eq!(listed.len(), 1);
            let target = fixture.stash_target(&listed[0]);
            fixture.put(file, "committed\n").await;
            fixture.commit(file, "conflicting change").await;
            for action in [StashAction::Apply, StashAction::Pop] {
                assert!(fixture.act(action, target.clone()).await.is_err());
                assert_eq!(fixture.stashes().await, listed);
                assert_eq!(
                    fixture
                        .git
                        .get_conflicts(fixture.project_options(), None)
                        .await
                        .unwrap()
                        .result
                        .conflicts
                        .len(),
                    1
                );
                let details = fixture
                    .git
                    .get_conflict_details(fixture.select_file(file), None)
                    .await
                    .unwrap()
                    .result;
                assert_eq!(details.ours.content.as_deref(), Some("committed\n"));
                assert_eq!(details.theirs.content.as_deref(), Some("stashed\n"));
                fixture
                    .git
                    .accept_conflict_side(
                        ConflictAcceptOptions {
                            project_path: fixture.project().into(),
                            file: file.into(),
                            side: GitConflictSide::Ours,
                        },
                        None,
                    )
                    .await
                    .unwrap();
                fixture
                    .git
                    .mark_conflict_resolved(fixture.select_file(file), None)
                    .await
                    .unwrap();
                assert!(
                    fixture
                        .git
                        .get_conflicts(fixture.project_options(), None)
                        .await
                        .unwrap()
                        .result
                        .conflicts
                        .is_empty()
                );
                assert_eq!(fixture.read(file).await, "committed\n");
            }
            fixture.act(StashAction::Drop, target).await.unwrap();
            assert!(fixture.stashes().await.is_empty());
            fixture
                .git
                .revert_commit(
                    RevertCommitOptions {
                        project_path: fixture.project().into(),
                        commit: "HEAD".into(),
                    },
                    None,
                )
                .await
                .unwrap();
            assert_eq!(fixture.read(file).await, fixture.original);
        })
        .await;
}

#[tokio::test]
async fn lists_stashes_by_index_so_listed_refs_drive_stash_actions() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.stash_changes("first synthetic stash").await;
            fixture.stash_changes("second synthetic stash").await;
            let stashes = fixture.stashes().await;
            assert_eq!(
                stashes
                    .iter()
                    .map(|stash| (
                        stash.index,
                        stash.reference.as_str(),
                        stash.message.as_str()
                    ))
                    .collect::<Vec<_>>(),
                [
                    (Number(0.0), "stash@{0}", "On main: second synthetic stash"),
                    (Number(1.0), "stash@{1}", "On main: first synthetic stash"),
                ],
            );
            fixture
                .act(StashAction::Drop, fixture.stash_target(&stashes[1]))
                .await
                .unwrap();
            let remaining = fixture.stashes().await;
            assert_eq!(remaining.len(), 1);
            assert_eq!(remaining[0].message, "On main: second synthetic stash");
        })
        .await;
}

#[tokio::test]
async fn stashes_pushed_in_the_same_second_list_and_act_through_their_own_selectors() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            for name in ["first", "second", "third"] {
                fixture.put("example.txt", &format!("{name}\n")).await;
                fixture.repo.run(&["stash", "push", "-m", name]).await;
            }
            let listed = fixture.stashes().await;
            assert_eq!(
                listed
                    .iter()
                    .map(|stash| (
                        stash.index,
                        stash.reference.as_str(),
                        stash.message.as_str()
                    ))
                    .collect::<Vec<_>>(),
                [
                    (Number(0.0), "stash@{0}", "On main: third"),
                    (Number(1.0), "stash@{1}", "On main: second"),
                    (Number(2.0), "stash@{2}", "On main: first"),
                ],
            );
            let [third, second, first] = listed.as_slice() else {
                panic!("{listed:?}");
            };
            fixture
                .act(StashAction::Apply, fixture.stash_target(second))
                .await
                .unwrap();
            assert_eq!(fixture.read("example.txt").await, "second\n");
            assert_eq!(hashes(&fixture.stashes().await), hashes(&listed));
            fixture
                .git
                .discard(fixture.select_file("example.txt"), None)
                .await
                .unwrap();
            fixture
                .act(StashAction::Drop, fixture.stash_target(second))
                .await
                .unwrap();
            let after_drop = fixture.stashes().await;
            assert_eq!(
                hashes(&after_drop),
                [third.hash.as_str(), first.hash.as_str()]
            );
            fixture
                .act(StashAction::Pop, fixture.stash_target(&after_drop[1]))
                .await
                .unwrap();
            assert_eq!(fixture.read("example.txt").await, "first\n");
            assert_eq!(hashes(&fixture.stashes().await), [third.hash.as_str()]);
        })
        .await;
}

#[tokio::test]
async fn a_stash_action_chosen_from_an_older_listing_fails_without_changing_the_repository() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.stash_changes("listed").await;
            let listed = fixture.stashes().await;
            fixture.put("example.txt", "external\n").await;
            fixture.repo.run(&["stash", "push", "-m", "external"]).await;
            let current = fixture.stashes().await;
            assert_eq!(current[1].hash, listed[0].hash);
            for reference in [listed[0].reference.as_str(), "stash@{5}"] {
                for action in [StashAction::Apply, StashAction::Pop, StashAction::Drop] {
                    let mut target = fixture.stash_target(&listed[0]);
                    target.stash_ref = reference.into();
                    let error = expect_service_error(
                        fixture.act(action, target).await,
                        Code::GIT_STALE_STASH,
                    );
                    assert_eq!(error.status, 409);
                }
            }
            assert_eq!(fixture.stashes().await, current);
            assert_eq!(fixture.read("example.txt").await, fixture.original);
        })
        .await;
}

#[tokio::test]
async fn a_stash_commit_stored_twice_lists_as_separately_selectable_entries() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.stash_changes("older").await;
            fixture.stash_changes("newer").await;
            let listed = fixture.stashes().await;
            let [newer, older] = listed.as_slice() else {
                panic!("{listed:?}");
            };
            fixture
                .repo
                .run(&["stash", "store", "-m", "stored again", &older.hash])
                .await;
            let duplicated = fixture.stashes().await;
            assert_eq!(
                duplicated
                    .iter()
                    .map(|stash| (stash.reference.as_str(), stash.hash.as_str()))
                    .collect::<Vec<_>>(),
                [
                    ("stash@{0}", older.hash.as_str()),
                    ("stash@{1}", newer.hash.as_str()),
                    ("stash@{2}", older.hash.as_str()),
                ],
            );
            fixture
                .act(StashAction::Drop, fixture.stash_target(&duplicated[2]))
                .await
                .unwrap();
            assert_eq!(
                hashes(&fixture.stashes().await),
                [older.hash.as_str(), newer.hash.as_str()]
            );
        })
        .await;
}

#[tokio::test]
async fn stash_and_file_history_subjects_keep_record_separator_bytes_inside_one_entry() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let subject = "split\x1einjected\x1einjected";
            fixture.put("example.txt", "separator stash\n").await;
            fixture.stash(subject).await;
            let stashes = fixture.stashes().await;
            assert_eq!(stashes.len(), 1);
            assert_eq!(stashes[0].message, format!("On main: {subject}"));
            fixture.put("example.txt", "separator commit\n").await;
            fixture.commit("example.txt", subject).await;
            let history = fixture
                .git
                .get_file_history(
                    FileHistoryOptions {
                        project_path: fixture.project().into(),
                        file: "example.txt".into(),
                        limit: None,
                    },
                    None,
                )
                .await
                .unwrap()
                .result
                .commits;
            assert_eq!(
                history
                    .iter()
                    .map(|commit| commit.subject.as_str())
                    .collect::<Vec<_>>(),
                [subject, "initial"]
            );
        })
        .await;
}
