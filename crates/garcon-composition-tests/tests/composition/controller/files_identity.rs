use std::{os::unix::fs::symlink, time::Duration};

use garcon_chats::store::{ChatRegistry, NewChatRegistryEntry};
use garcon_contract::{chat_id::parse_chat_id, preambles::ChatPreambleSelection};
use garcon_controller::workspace_version::open_workspace;
use serde_json::{Value, json};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

use super::*;

mod file_routes;
mod file_service;

const CHAT: &str = "1000000000000001";
const OUTSIDE_CHAT: &str = "1000000000000002";

struct Fixture {
    base: std::path::PathBuf,
    project: std::path::PathBuf,
    outside: std::path::PathBuf,
    address: std::net::SocketAddr,
}

async fn with_files(check: impl AsyncFnOnce(Fixture)) {
    LocalSet::new()
        .run_until(async {
            let temporary = tempfile::tempdir().unwrap();
            let root = temporary.path().canonicalize().unwrap();
            let base = root.join("base");
            let project = base.join("project");
            let outside = root.join("outside");
            fs::create_dir_all(project.join("src")).await.unwrap();
            fs::create_dir(&outside).await.unwrap();
            fs::write(project.join("src/file.ts"), "content\n")
                .await
                .unwrap();
            let mut config = config(&root);
            config.project_base_path = base.to_str().unwrap().into();
            config.auth_disabled = true;
            let workspace = Path::new(&config.workspace_dir);
            fs::create_dir_all(workspace).await.unwrap();
            open_workspace(workspace).await.unwrap();
            let chats = ChatRegistry::open(workspace).await.unwrap();
            for (id, path) in [(CHAT, &project), (OUTSIDE_CHAT, &outside)] {
                chats
                    .add_chat(NewChatRegistryEntry::new(
                        parse_chat_id(&json!(id)).unwrap(),
                        "direct-openai-compatible".into(),
                        "synthetic-model".into(),
                        path.to_str().unwrap().into(),
                        ChatPreambleSelection {
                            revision: 0,
                            ordered_preamble_ids: Vec::new(),
                        },
                    ))
                    .unwrap();
            }
            chats.flush().await.unwrap();
            let server = start_controller(config).await;
            let address = ([127, 0, 0, 1], server.address.port()).into();
            check(Fixture {
                base,
                project,
                outside,
                address,
            })
            .await;
            server.shutdown().await.unwrap();
        })
        .await;
}

impl Fixture {
    async fn identity(&self, project: &Path, file: &str, chat: Option<&str>) -> (u16, Value) {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("projectPath", project.to_str().unwrap());
        query.append_pair("path", file);
        if let Some(chat) = chat {
            query.append_pair("chatId", chat);
        }
        let query = query.finish();
        let reply = self.request("identity", "GET", &query, None).await;
        (reply.status, reply.json())
    }

    async fn request(
        &self,
        endpoint: &str,
        method: &str,
        query: &str,
        input: Option<Value>,
    ) -> Reply {
        let payload = input.map(|value| value.to_string());
        let wire = timeout(Duration::from_secs(5), async {
            let mut socket = TcpStream::connect(self.address).await.unwrap();
            let mut headers = format!(
                "{method} /api/v1/files/{endpoint}?{query} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n"
            );
            if let Some(payload) = &payload {
                headers.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", payload.len()));
            }
            headers.push_str("\r\n");
            socket.write_all(headers.as_bytes()).await.unwrap();
            if let Some(payload) = &payload {
                socket.write_all(payload.as_bytes()).await.unwrap();
            }
            let mut wire = Vec::new();
            socket.read_to_end(&mut wire).await.unwrap();
            wire
        }).await.unwrap();
        let separator = wire
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap();
        let headers = std::str::from_utf8(&wire[..separator]).unwrap().to_owned();
        let status = headers
            .split_ascii_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        Reply {
            status,
            headers,
            body: wire[separator + 4..].to_vec(),
        }
    }
}

struct Reply {
    status: u16,
    headers: String,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        garcon_js::json::from_slice(&self.body).unwrap()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find_map(|(key, value)| key.eq_ignore_ascii_case(name).then(|| value.trim()))
    }
}

fn identity(root: &Path, file: &str) -> Value {
    json!({"executorId":"local","canonicalFileRootPath":root.to_str().unwrap(),
        "normalizedRelativePath":file,"type":"file"})
}

#[tokio::test]
async fn rejects_a_direct_project_selector_outside_the_configured_base() {
    with_files(async |f| {
        let (status, body) = f.identity(&f.outside, "secret.ts", None).await;
        assert_eq!(status, 403);
        assert_eq!(body["errorCode"], "outside_project_base");
    })
    .await;
}

#[tokio::test]
async fn canonicalizes_project_and_file_aliases_into_one_identity() {
    with_files(async |f| {
        let alias = f.base.join("project-alias");
        symlink(&f.project, &alias).unwrap();
        symlink("file.ts", f.project.join("src/file-alias.ts")).unwrap();
        let direct = f.identity(&f.project, "src/file.ts", None).await;
        let aliased = f.identity(&alias, "src/file-alias.ts", None).await;
        assert_eq!(direct.0, 200);
        assert_eq!(direct.1["identity"], identity(&f.project, "src/file.ts"));
        assert_eq!(aliased, direct);
    })
    .await;
}

#[tokio::test]
async fn resolves_a_sibling_project_file_against_the_configured_base_identity() {
    with_files(async |f| {
        fs::create_dir_all(f.base.join("sibling/src"))
            .await
            .unwrap();
        fs::write(f.base.join("sibling/src/other.ts"), "sibling\n")
            .await
            .unwrap();
        let (status, body) = f.identity(&f.base, "sibling/src/other.ts", None).await;
        assert_eq!(status, 200);
        assert_eq!(body["identity"], identity(&f.base, "sibling/src/other.ts"));
    })
    .await;
}

#[tokio::test]
async fn canonicalizes_an_in_root_symlink_to_an_in_root_file() {
    with_files(async |f| {
        symlink(
            f.project.join("src/file.ts"),
            f.project.join("src/in-root.ts"),
        )
        .unwrap();
        let (status, body) = f.identity(&f.project, "src/in-root.ts", None).await;
        assert_eq!(status, 200);
        assert_eq!(body["identity"], identity(&f.project, "src/file.ts"));
    })
    .await;
}

#[tokio::test]
async fn gives_chat_identity_precedence_over_a_direct_project_selector() {
    with_files(async |f| {
        let (status, body) = f.identity(&f.outside, "src/file.ts", Some(CHAT)).await;
        assert_eq!(status, 200);
        assert_eq!(body["identity"], identity(&f.project, "src/file.ts"));
    })
    .await;
}

#[tokio::test]
async fn rejects_an_encoded_parent_traversal_path() {
    with_files(async |f| {
        assert_eq!(f.identity(&f.project, "../outside.txt", None).await.0, 400);
    })
    .await;
}

#[tokio::test]
async fn rejects_an_absolute_file_path() {
    with_files(async |f| {
        let absolute = f.project.join("src/file.ts");
        assert_eq!(
            f.identity(&f.project, absolute.to_str().unwrap(), None)
                .await
                .0,
            400
        );
    })
    .await;
}

#[tokio::test]
async fn resolves_directories_and_the_project_root_without_following_escaping_aliases() {
    with_files(async |f| {
        symlink(f.project.join("src"), f.project.join("alias")).unwrap();
        symlink(&f.outside, f.project.join("escape")).unwrap();
        for (path, relative) in [("src", "src"), ("alias", "src"), (".", "")] {
            let (status, body) = f.identity(&f.project, path, None).await;
            assert_eq!(status, 200);
            assert_eq!(
                body["identity"],
                json!({
                    "executorId": "local",
                    "canonicalFileRootPath": f.project,
                    "normalizedRelativePath": relative,
                    "type": "directory"
                })
            );
        }
        assert_eq!(f.identity(&f.project, "escape", None).await.0, 403);
    })
    .await;
}

#[tokio::test]
async fn returns_not_found_for_a_missing_target() {
    with_files(async |f| {
        assert_eq!(f.identity(&f.project, "src/missing.ts", None).await.0, 404);
    })
    .await;
}

#[tokio::test]
async fn rejects_a_file_alias_that_escapes_the_canonical_project_root() {
    with_files(async |f| {
        let secret = f.outside.join("secret.ts");
        fs::write(&secret, "synthetic\n").await.unwrap();
        symlink(&secret, f.project.join("src/secret.ts")).unwrap();
        let (status, body) = f.identity(&f.project, "src/secret.ts", None).await;
        assert_eq!(status, 403);
        assert!(body.get("identity").is_none());
    })
    .await;
}
