use garcon_contract::file_contracts::{
    FILE_REVISION_HEADER, FileTreeResponse, MAX_FILE_VIEW_BYTES, ReadTextResponse,
    is_file_revision, parse_save_text_response,
};

use super::*;

const SOURCE: &str = "src/file.ts";

fn query(key: &str, root: &Path, file: Option<&str>) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair(key, root.to_str().unwrap());
    if let Some(file) = file {
        query.append_pair("path", file);
    }
    query.finish()
}

impl Fixture {
    async fn tree(&self, path: &Path) -> Value {
        let reply = self
            .request("tree", "GET", &query("path", path, None), None)
            .await;
        assert_eq!(reply.status, 200, "{:?}", reply.body);
        let body = reply.json();
        assert!(serde_json::from_value::<FileTreeResponse>(body.clone()).is_ok());
        body
    }

    async fn get(&self, endpoint: &str, project: &Path, file: Option<&str>) -> Reply {
        self.request(endpoint, "GET", &query("projectPath", project, file), None)
            .await
    }

    async fn save(&self, file: &str, input: Value) -> Reply {
        self.request(
            "text",
            "PUT",
            &query("projectPath", &self.project, Some(file)),
            Some(input),
        )
        .await
    }

    async fn revision(&self) -> String {
        let reply = self.get("text", &self.project, Some(SOURCE)).await;
        assert_eq!(reply.status, 200, "{:?}", reply.body);
        serde_json::from_value::<ReadTextResponse>(reply.json())
            .unwrap()
            .revision
    }
}

fn assert_error(reply: &Reply, status: u16, code: &str) {
    assert_eq!(reply.status, status, "{:?}", reply.body);
    assert_eq!(reply.json()["errorCode"], code);
}

fn save(content: &str, revision: &str, policy: &str) -> Value {
    json!({"content":content,"expectedRevision":revision,"conflictResolution":policy})
}

#[tokio::test]
async fn returns_a_parsed_base_scoped_tree_response() {
    with_files(async |f| {
        let reply = f.request("tree", "GET", "", None).await;
        assert_eq!(reply.status, 200);
        let body = reply.json();
        let tree: FileTreeResponse = serde_json::from_value(body.clone()).unwrap();
        assert_eq!(tree.file_root_path, f.base.to_str().unwrap());
        assert_eq!(
            body["directory"],
            json!({"path":f.base,"relativePath":"","parentPath":null,
            "breadcrumbs":[{"name":"base","path":f.base}]})
        );
        assert!(tree.entries.iter().any(|entry| entry.name == "project"
            && entry.path == f.project.to_str().unwrap()
            && entry.relative_path == "project"));
    })
    .await;
}

#[tokio::test]
async fn rejects_tree_navigation_outside_the_configured_base() {
    with_files(async |f| {
        let reply = f
            .request("tree", "GET", &query("path", &f.outside, None), None)
            .await;
        assert_error(&reply, 403, "outside_project_base");
    })
    .await;
}

#[tokio::test]
async fn returns_explicit_errors_for_missing_and_non_directory_tree_targets() {
    with_files(async |f| {
        for (path, status, code) in [
            (
                f.project.join("missing"),
                404,
                "FILE_TREE_DIRECTORY_NOT_FOUND",
            ),
            (f.project.join(SOURCE), 400, "FILE_TREE_DIRECTORY_REQUIRED"),
        ] {
            let reply = f
                .request("tree", "GET", &query("path", &path, None), None)
                .await;
            assert_error(&reply, status, code);
        }
    })
    .await;
}

#[tokio::test]
async fn lists_files_with_project_relative_paths_and_excludes_directories() {
    with_files(async |f| {
        let reply = f.get("list", &f.project, None).await;
        assert_eq!(reply.status, 200);
        assert_eq!(
            reply.json(),
            json!([{"name":"file.ts","path":f.project.join(SOURCE),
            "relativePath":SOURCE,"type":"file"}])
        );
    })
    .await;
}

#[tokio::test]
async fn navigates_to_parent_and_sibling_directories_inside_the_base() {
    with_files(async |f| {
        let sibling = f.base.join("sibling-project");
        fs::create_dir(&sibling).await.unwrap();
        let project = f.tree(&f.project).await;
        assert_eq!(project["directory"]["parentPath"], json!(f.base));
        assert_eq!(project["fileRootPath"], json!(f.base));
        assert_eq!(
            project["directory"]["breadcrumbs"]
                .as_array()
                .unwrap()
                .last(),
            Some(&json!({"name":"project","path":f.project}))
        );
        let parent = f.tree(&f.base).await;
        for (path, name) in [(&f.project, "project"), (&sibling, "sibling-project")] {
            assert!(parent["entries"].as_array().unwrap().iter().any(|entry| {
                entry["path"] == json!(path)
                    && entry["name"] == name
                    && entry["type"] == "directory"
            }));
        }
    })
    .await;
}

#[tokio::test]
async fn omits_tree_entries_whose_symlink_targets_escape_the_base() {
    with_files(async |f| {
        symlink(&f.outside, f.project.join("unsafe-link")).unwrap();
        let tree = f.tree(&f.project).await;
        assert!(
            tree["entries"]
                .as_array()
                .unwrap()
                .iter()
                .all(|entry| entry["name"] != "unsafe-link")
        );
    })
    .await;
}

#[tokio::test]
async fn omits_cyclic_entries_without_failing_the_readable_directory() {
    with_files(async |f| {
        symlink("cycle-b", f.project.join("cycle-a")).unwrap();
        symlink("cycle-a", f.project.join("cycle-b")).unwrap();
        let tree = f.tree(&f.project).await;
        let entries = tree["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["name"], "src");
    })
    .await;
}

#[tokio::test]
async fn lists_heavy_hidden_and_reserved_looking_names_in_the_files_browser() {
    with_files(async |f| {
        fs::create_dir(f.project.join("node_modules"))
            .await
            .unwrap();
        fs::create_dir(f.project.join(".git")).await.unwrap();
        fs::write(f.project.join("build"), "visible\n")
            .await
            .unwrap();
        let tree = f.tree(&f.project).await;
        for (name, kind) in [
            ("node_modules", "directory"),
            (".git", "directory"),
            ("build", "file"),
        ] {
            assert!(
                tree["entries"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| { entry["name"] == name && entry["type"] == kind })
            );
        }
    })
    .await;
}

#[tokio::test]
async fn skips_heavy_directories_and_does_not_walk_past_the_depth_cap() {
    with_files(async |f| {
        let heavy = f.project.join("node_modules/package");
        let deep = "d0/d1/d2/d3/d4/d5/d6/d7/d8/d9";
        fs::create_dir_all(&heavy).await.unwrap();
        fs::write(heavy.join("index.js"), "not listed")
            .await
            .unwrap();
        let dir = f.project.join(deep);
        fs::create_dir_all(dir.join("too-deep")).await.unwrap();
        fs::write(dir.join("visible.txt"), "visible").await.unwrap();
        fs::write(dir.join("too-deep/hidden.txt"), "not listed")
            .await
            .unwrap();
        let reply = f.get("list", &f.project, None).await;
        assert_eq!(reply.status, 200);
        let listing = reply.json();
        let relatives: Vec<_> = listing
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["relativePath"].as_str().unwrap())
            .collect();
        assert!(relatives.contains(&SOURCE));
        assert!(relatives.contains(&format!("{deep}/visible.txt").as_str()));
        assert!(!relatives.contains(&"node_modules/package/index.js"));
        assert!(!relatives.contains(&format!("{deep}/too-deep/hidden.txt").as_str()));
    })
    .await;
}

#[tokio::test]
async fn rejects_direct_project_paths_outside_the_configured_base() {
    with_files(async |f| {
        let reply = f.get("list", &f.outside, None).await;
        assert_error(&reply, 403, "outside_project_base");
    })
    .await;
}

#[tokio::test]
async fn rejects_chat_project_paths_outside_the_configured_base() {
    with_files(async |f| {
        let reply = f
            .request("list", "GET", &format!("chatId={OUTSIDE_CHAT}"), None)
            .await;
        assert_error(&reply, 403, "outside_project_base");
    })
    .await;
}

#[tokio::test]
async fn returns_404_for_missing_project_roots_during_path_resolution() {
    with_files(async |f| {
        let missing = f.project.join("missing");
        let reply = f.get("list", &missing, None).await;
        assert_eq!(reply.status, 404);
        assert_eq!(
            reply.json()["error"],
            format!("Project path not found: {}", missing.display())
        );
    })
    .await;
}

#[tokio::test]
async fn returns_404_for_unresolvable_project_roots_during_path_canonicalization() {
    with_files(async |f| {
        let dangling = f.project.join("dangling");
        let file = f.project.join(SOURCE);
        symlink(f.project.join("missing"), &dangling).unwrap();
        for path in [
            dangling.clone(),
            dangling.join("project"),
            file.join("project"),
        ] {
            let reply = f.get("list", &path, None).await;
            assert_eq!(reply.status, 404, "{}", path.display());
            assert_eq!(
                reply.json()["error"],
                format!("Project path not found: {}", path.display())
            );
        }
    })
    .await;
}

#[tokio::test]
async fn rejects_project_roots_that_resolve_outside_the_configured_base_through_symlinks() {
    with_files(async |f| {
        let link = f.project.join("external");
        symlink(&f.outside, &link).unwrap();
        assert_error(
            &f.get("list", &link, None).await,
            403,
            "outside_project_base",
        );
    })
    .await;
}

#[tokio::test]
async fn rejects_reads_through_project_symlinks_that_resolve_outside_the_project_root() {
    with_files(async |f| {
        let secret = f.outside.join("secret.txt");
        fs::write(&secret, "outside contents").await.unwrap();
        symlink(&secret, f.project.join("link.txt")).unwrap();
        let reply = f.get("text", &f.project, Some("link.txt")).await;
        assert_eq!(reply.status, 403);
        assert_eq!(reply.json()["error"], "Path must be under project root");
    })
    .await;
}

#[tokio::test]
async fn rejects_binary_content_reads_through_an_escaping_file_symlink() {
    with_files(async |f| {
        let secret = f.outside.join("secret.png");
        fs::write(&secret, "outside image bytes").await.unwrap();
        symlink(&secret, f.project.join("link.png")).unwrap();
        let reply = f.get("content", &f.project, Some("link.png")).await;
        assert_eq!(reply.status, 403);
        assert!(
            !String::from_utf8(reply.body)
                .unwrap()
                .contains("outside image bytes")
        );
    })
    .await;
}

#[tokio::test]
async fn returns_in_root_image_content_with_its_mime_type() {
    with_files(async |f| {
        let bytes = [137, 80, 78, 71, 13, 10, 26, 10];
        fs::write(f.project.join("image.png"), bytes).await.unwrap();
        let reply = f.get("content", &f.project, Some("image.png")).await;
        assert_eq!(reply.status, 200);
        assert_eq!(reply.header("content-type"), Some("image/png"));
        assert_eq!(reply.body, bytes);
    })
    .await;
}

#[tokio::test]
async fn rejects_oversized_text_and_binary_files_before_buffering_them() {
    with_files(async |f| {
        let path = f.project.join("large.bin");
        fs::File::create(path)
            .await
            .unwrap()
            .set_len((MAX_FILE_VIEW_BYTES + 1) as u64)
            .await
            .unwrap();
        for endpoint in ["text", "content"] {
            assert_error(
                &f.get(endpoint, &f.project, Some("large.bin")).await,
                413,
                "FILE_TOO_LARGE",
            );
        }
    })
    .await;
}

#[tokio::test]
async fn rejects_writes_through_project_symlink_directories_that_resolve_outside_the_project_root()
{
    with_files(async |f| {
        symlink(&f.outside, f.project.join("outside-dir")).unwrap();
        let reply = f
            .save(
                "outside-dir/new.txt",
                save("escape", "v1:outside", "overwrite"),
            )
            .await;
        assert_eq!(reply.status, 403);
        assert_eq!(reply.json()["error"], "Path must be under project root");
        assert!(!f.outside.join("new.txt").exists());
    })
    .await;
}

#[tokio::test]
async fn rejects_a_revision_check_for_a_directory() {
    with_files(async |f| {
        assert_error(
            &f.get("revision", &f.project, Some("src")).await,
            400,
            "FILE_PATH_MUST_IDENTIFY_FILE",
        );
    })
    .await;
}

#[tokio::test]
async fn returns_anchored_revisions_for_text_and_raw_content_reads() {
    with_files(async |f| {
        let reply = f.get("text", &f.project, Some(SOURCE)).await;
        assert_eq!(reply.status, 200);
        let text: ReadTextResponse = serde_json::from_value(reply.json()).unwrap();
        assert_eq!(text.content, "content\n");
        let reply = f.get("content", &f.project, Some(SOURCE)).await;
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, b"content\n");
        assert_eq!(
            reply.header(FILE_REVISION_HEADER),
            Some(text.revision.as_str())
        );
    })
    .await;
}

#[tokio::test]
async fn reports_ready_and_missing_file_revisions() {
    with_files(async |f| {
        let reply = f.get("revision", &f.project, Some(SOURCE)).await;
        assert_eq!(reply.status, 200);
        let ready = reply.json();
        assert_eq!(ready["status"], "ready");
        assert!(is_file_revision(&ready["revision"]));
        fs::remove_file(f.project.join(SOURCE)).await.unwrap();
        let reply = f.get("revision", &f.project, Some(SOURCE)).await;
        assert_eq!(reply.status, 200);
        assert_eq!(reply.json(), json!({"status":"missing"}));
    })
    .await;
}

#[tokio::test]
async fn saves_from_a_matching_revision_and_returns_the_new_revision() {
    with_files(async |f| {
        let before = f.revision().await;
        let reply = f.save(SOURCE, save("edited\n", &before, "reject")).await;
        assert_eq!(reply.status, 200);
        let saved = parse_save_text_response(&reply.json()).unwrap();
        assert_ne!(saved.revision, before);
        assert_eq!(f.revision().await, saved.revision);
        assert_eq!(
            fs::read_to_string(f.project.join(SOURCE)).await.unwrap(),
            "edited\n"
        );
    })
    .await;
}

#[tokio::test]
async fn rejects_a_stale_save_without_changing_the_external_content() {
    with_files(async |f| {
        let before = f.revision().await;
        let file = f.project.join(SOURCE);
        fs::write(&file, "external\n").await.unwrap();
        let reply = f.save(SOURCE, save("stale\n", &before, "reject")).await;
        assert_error(&reply, 409, "FILE_REVISION_CONFLICT");
        assert_eq!(fs::read_to_string(&file).await.unwrap(), "external\n");
    })
    .await;
}

#[tokio::test]
async fn overwrites_changed_or_deleted_files_only_with_explicit_overwrite_intent() {
    with_files(async |f| {
        let file = f.project.join(SOURCE);
        for deleted in [false, true] {
            let baseline = f.revision().await;
            if deleted {
                fs::remove_file(&file).await.unwrap();
            } else {
                fs::write(&file, "externally changed").await.unwrap();
            }
            let refusal = f.save(SOURCE, save("recreated", &baseline, "reject")).await;
            assert_error(&refusal, 409, "FILE_REVISION_CONFLICT");
            if deleted {
                assert!(!file.exists());
            } else {
                assert_eq!(
                    fs::read_to_string(&file).await.unwrap(),
                    "externally changed"
                );
            }
            let reply = f
                .save(SOURCE, save("recreated", &baseline, "overwrite"))
                .await;
            assert_eq!(reply.status, 200);
            assert_ne!(
                parse_save_text_response(&reply.json()).unwrap().revision,
                baseline
            );
            assert_eq!(fs::read_to_string(&file).await.unwrap(), "recreated");
        }
    })
    .await;
}

#[tokio::test]
async fn serializes_checked_saves_so_only_one_request_can_use_a_revision() {
    with_files(async |f| {
        let baseline = f.revision().await;
        let (first, second) = tokio::join!(
            f.save(SOURCE, save("first", &baseline, "reject")),
            f.save(SOURCE, save("second", &baseline, "reject")),
        );
        let winner = match (first.status, second.status) {
            (200, 409) => "first",
            (409, 200) => "second",
            pair => panic!("expected one successful writer, got {pair:?}"),
        };
        assert_eq!(
            fs::read_to_string(f.project.join(SOURCE)).await.unwrap(),
            winner
        );
    })
    .await;
}

#[tokio::test]
async fn requires_a_complete_typed_save_request() {
    with_files(async |f| {
        assert_error(
            &f.save(SOURCE, json!({"content":"unsafe"})).await,
            400,
            "VALIDATION_FAILED",
        );
        assert_eq!(
            fs::read_to_string(f.project.join(SOURCE)).await.unwrap(),
            "content\n"
        );
    })
    .await;
}

fn directory_errors(f: &Fixture) -> [(std::path::PathBuf, u16, &'static str); 4] {
    [
        (f.project.join("missing"), 404, "FILE_NOT_FOUND"),
        (f.project.join("missing/deeper"), 404, "FILE_NOT_FOUND"),
        (f.project.join(SOURCE), 400, "FILE_DIRECTORY_REQUIRED"),
        (f.outside.clone(), 403, "FILE_OUTSIDE_ROOT"),
    ]
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn rejects_names_that_address_anything_but_one_new_child() {
    with_files(async |f| {
        let parent = query("path", &f.project, None);
        for name in [
            json!(""),
            json!("."),
            json!(".."),
            json!("a/b"),
            json!("a\\b"),
            json!("../escape"),
            json!("line\nbreak"),
            json!("nul\0byte"),
            json!("x".repeat(256)),
            json!(42),
            Value::Null,
        ] {
            let reply = f
                .request("directories", "POST", &parent, Some(json!({"name":name})))
                .await;
            assert_error(&reply, 400, "VALIDATION_FAILED");
        }
        let mut entries = fs::read_dir(&f.project).await.unwrap();
        assert_eq!(
            entries.next_entry().await.unwrap().unwrap().file_name(),
            "src"
        );
        assert!(entries.next_entry().await.unwrap().is_none());
        assert!(!f.base.join("escape").exists());
    })
    .await;
}

#[tokio::test]
async fn takes_the_directory_target_only_from_the_url() {
    with_files(async |f| {
        let parent = query("path", &f.project, None);
        for input in [
            json!({"name":"child","path":f.outside}),
            json!({"name":"child","parentPath":f.outside}),
            json!({"name":"child","executorId":"local"}),
        ] {
            let reply = f.request("directories", "POST", &parent, Some(input)).await;
            assert_error(&reply, 400, "VALIDATION_FAILED");
        }
        let reply = f
            .request("directories", "POST", "", Some(json!({"name":"child"})))
            .await;
        assert_eq!(reply.status, 400);
        assert!(!f.project.join("child").exists());
        assert!(!f.outside.join("child").exists());
    })
    .await;
}

#[tokio::test]
async fn tells_a_browsed_path_that_names_no_directory_apart_from_other_failures() {
    with_files(async |f| {
        for (path, status, code) in directory_errors(&f) {
            let reply = f
                .request("browse", "GET", &query("path", &path, None), None)
                .await;
            assert_error(&reply, status, code);
        }
    })
    .await;
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn requires_an_existing_parent_directory_inside_the_configured_base() {
    with_files(async |f| {
        let link = f.project.join("outside-dir");
        symlink(&f.outside, &link).unwrap();
        for (path, status, code) in
            directory_errors(&f)
                .into_iter()
                .chain([(link, 403, "FILE_OUTSIDE_ROOT")])
        {
            let reply = f
                .request(
                    "directories",
                    "POST",
                    &query("path", &path, None),
                    Some(json!({"name":"child"})),
                )
                .await;
            assert_error(&reply, status, code);
        }
        assert!(
            fs::read_dir(&f.outside)
                .await
                .unwrap()
                .next_entry()
                .await
                .unwrap()
                .is_none()
        );
        assert!(!f.project.join("missing").exists());
    })
    .await;
}
