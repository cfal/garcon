use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    rc::Rc,
    time::Duration,
};

use garcon_base::log::create_agent_logger;
use garcon_contract::chat_types::ChatMessage;
use garcon_interface::native_message_source::NativeSourced;
use garcon_js::json::Opaque;
use serde_json::{Value, json};
use tokio::{
    fs,
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::mpsc,
    task::LocalSet,
    time::{sleep, timeout},
};

use crate::{
    cli_process_transport::{
        ClaudeProcessOptions, ClaudeProcessSignal, ClaudeProcessTransport,
        ClaudeProcessTransportOptions, spawn_claude_subprocess,
    },
    cli_protocol::{
        ClaudeReportedSessionState, ClaudeResultCorrelation, ClaudeTurnState,
        claude_provider_session_state,
    },
    history_loader::convert_claude_entries,
    slash_command_discovery::parse_init_slash_commands,
};

const WAIT: Duration = Duration::from_secs(30);
const INPUT: &str = "00000000-0000-4000-8000-000000000001";
const FIRST: &str = "00000000-0000-4000-8000-000000000002";
const SECOND: &str = "00000000-0000-4000-8000-000000000003";
const CONTROL: &str = "00000000-0000-4000-8000-000000000004";
const PREFIX: &str = "The user sent steering guidance for the active task:\n\n";
static SCRIPTED_CLI: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Model {
    process: Child,
    input: Option<ChildStdin>,
    output: Lines<BufReader<ChildStdout>>,
}

impl Model {
    async fn start(crate_dir: &Path) -> (Self, String) {
        let mut process = Command::new("bun")
            .arg(crate_dir.join("tests/fixtures/steering-model.ts"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut model = Self {
            input: process.stdin.take(),
            output: BufReader::new(process.stdout.take().unwrap()).lines(),
            process,
        };
        let ready = model.next().await;
        (model, ready["baseUrl"].as_str().unwrap().to_owned())
    }

    async fn next(&mut self) -> Value {
        let line = timeout(WAIT, self.output.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("scripted provider fixture exited");
        garcon_js::json::from_str(&line).unwrap()
    }

    async fn call(&mut self, value: Value) -> Value {
        self.input
            .as_mut()
            .unwrap()
            .write_all(format!("{value}\n").as_bytes())
            .await
            .unwrap();
        self.next().await
    }

    async fn script(&mut self, blocks: Vec<Value>) {
        self.call(json!({"op":"script","blocks":blocks})).await;
    }

    async fn hold(&mut self, name: &str, blocks: Vec<Value>) {
        self.call(json!({"op":"hold","name":name,"blocks":blocks}))
            .await;
    }

    async fn action(&mut self, op: &str, name: &str) {
        self.call(json!({"op":op,"name":name})).await;
    }

    async fn requests(&mut self) -> Vec<Value> {
        serde_json::from_value(self.call(json!({"op":"requests"})).await).unwrap()
    }

    async fn close(&mut self) {
        drop(self.input.take());
        assert!(
            timeout(WAIT, self.process.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
}

enum Event {
    Frame(Opaque),
    Failure(String),
    Eof,
}

struct Harness {
    transport: ClaudeProcessTransport,
    receive: mpsc::UnboundedReceiver<Event>,
    frames: Vec<Opaque>,
    model: Model,
    session: String,
    project: PathBuf,
    history: PathBuf,
    _root: tempfile::TempDir,
    accept_interrupt_exit: bool,
}

impl Harness {
    async fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let home = root.path().join("home");
        let config = root.path().join("claude-config");
        for dir in [&project, &home, &config] {
            fs::create_dir(dir).await.unwrap();
        }
        let session = uuid::Uuid::new_v4().to_string();
        let project_key: String = project
            .to_str()
            .unwrap()
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect();
        let history = config
            .join("projects")
            .join(project_key)
            .join(format!("{session}.jsonl"));
        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let executable = crate_dir.join("../../integration-tests/node_modules/.bin/claude");
        assert!(
            executable.is_file(),
            "Pinned Claude CLI is missing at {}; run `bun install --cwd integration-tests --frozen-lockfile` from the repository root",
            executable.display()
        );
        let (model, url) = Model::start(crate_dir).await;
        let mut environment = std::env::vars_os()
            .filter(|(key, _)| {
                let key = key.to_string_lossy();
                !(key.starts_with("ANTHROPIC_")
                    || key.starts_with("CLAUDE")
                    || key.starts_with("XDG_"))
            })
            .collect::<indexmap::IndexMap<_, _>>();
        environment.extend(
            [
                ("HOME", home.into_os_string()),
                ("CLAUDE_CONFIG_DIR", config.into_os_string()),
                ("ANTHROPIC_API_KEY", "garcon-scripted-claude-key".into()),
                ("ANTHROPIC_AUTH_TOKEN", "".into()),
                ("ANTHROPIC_BASE_URL", url.into()),
                ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
                ("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1".into()),
            ]
            .map(|(key, value)| (OsString::from(key), value)),
        );
        let session_arg = format!("--session-id={session}");
        let process = spawn_claude_subprocess(ClaudeProcessOptions {
            proxy: Default::default(),
            executable: executable.into_os_string(),
            arguments: [
                "--print",
                "--output-format",
                "stream-json",
                "--input-format",
                "stream-json",
                "--replay-user-messages",
                "--verbose",
                "--model",
                "haiku",
                "--permission-mode",
                "bypassPermissions",
                "--effort",
                "low",
                &session_arg,
                "-p",
                "",
            ]
            .map(OsString::from)
            .into(),
            cwd: project.clone(),
            environment,
        })
        .await
        .unwrap_or_else(|error| {
            panic!("Could not launch pinned Claude CLI (run `bun run setup:integration`): {error}")
        });
        let (send, receive) = mpsc::unbounded_channel();
        let transport = ClaudeProcessTransport::new(ClaudeProcessTransportOptions {
            process,
            logger: create_agent_logger("scripted-steering"),
            session_id: session.clone(),
            on_message: Rc::new({
                let send = send.clone();
                move |frame| {
                    let _ = send.send(Event::Frame(frame));
                }
            }),
            on_failure: Rc::new({
                let send = send.clone();
                move |failure| {
                    let _ = send.send(Event::Failure(failure.message));
                }
            }),
            on_eof: Rc::new(move || {
                let _ = send.send(Event::Eof);
            }),
            on_exit: Rc::new(|_| {}),
            max_stdout_frame_bytes: None,
        });
        Self {
            transport,
            receive,
            frames: vec![],
            model,
            session,
            project,
            history,
            _root: root,
            accept_interrupt_exit: false,
        }
    }

    async fn send(&self, frame: Value) {
        self.transport
            .write_line(frame.to_string(), Default::default())
            .await
            .unwrap();
    }

    async fn user(&self, id: &str, text: &str, queued: bool) {
        let mut frame = json!({"type":"user","message":{"role":"user","content":[{"type":"text","text":text}]},
            "session_id":self.session,"uuid":id,"parent_tool_use_id":null});
        if queued {
            frame["priority"] = json!("next");
        }
        self.send(frame).await;
    }

    async fn until(&mut self, label: &str, matches: impl Fn(&Value, usize) -> bool) -> usize {
        timeout(WAIT, async {
            loop {
                if let Some(index) = self
                    .frames
                    .iter()
                    .enumerate()
                    .position(|(i, frame)| matches(frame, i))
                {
                    return index;
                }
                match self.receive.recv().await {
                    Some(Event::Frame(frame)) => self.frames.push(frame),
                    Some(Event::Failure(error)) => panic!("{label}: {error}"),
                    Some(Event::Eof) | None => panic!(
                        "Claude stdout ended before {label}; stderr {:?}",
                        self.transport.stderr_summary()
                    ),
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "Timed out waiting for {label}; frames {:?}; stderr {:?}",
                self.frames,
                self.transport.stderr_summary()
            )
        })
    }

    async fn lifecycle(&mut self, id: &str, state: &str) -> usize {
        self.until(state, |frame, _| lifecycle(frame, id, state))
            .await
    }

    async fn idle_after(&mut self, index: usize) {
        self.until("provider idle", |frame, i| {
            i > index
                && claude_provider_session_state(frame) == Some(ClaudeReportedSessionState::Idle)
        })
        .await;
    }

    async fn result_for(&mut self, id: &str) -> usize {
        self.until("input result", |frame, _| {
            frame["type"] == "result" && frame["user_message_uuid"] == id
        })
        .await
    }

    async fn result_text(&mut self, text: &str) -> usize {
        self.until("result text", |frame, _| {
            frame["type"] == "result" && frame["result"] == text
        })
        .await
    }

    fn results(&self) -> Vec<&Value> {
        self.frames
            .iter()
            .filter(|frame| frame["type"] == "result")
            .map(|frame| &**frame)
            .collect()
    }

    async fn release_file(&self, name: &str) {
        fs::write(self.project.join(name), "release").await.unwrap();
    }

    async fn entries(
        &self,
        ready: impl Fn(&[NativeSourced<Opaque>]) -> bool,
    ) -> Vec<NativeSourced<Opaque>> {
        timeout(WAIT, async {
            loop {
                match fs::read_to_string(&self.history).await {
                    Ok(data) => {
                        let parsed = data
                            .lines()
                            .filter(|line| !line.is_empty())
                            .map(|line| {
                                garcon_js::json::from_str::<Opaque>(line).map(NativeSourced::new)
                            })
                            .collect::<Result<Vec<_>, _>>();
                        if let Ok(entries) = parsed
                            && ready(&entries)
                        {
                            return entries;
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => panic!("{error}"),
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("native history was not written")
    }

    async fn settled(mut self) {
        if !self.accept_interrupt_exit {
            self.model.call(json!({"op":"settled"})).await;
        }
        self.transport.retire().await.unwrap();
        let status = self.transport.exited().await.unwrap();
        assert!(
            self.accept_interrupt_exit || status == 0,
            "Claude exited {status}"
        );
        self.model.close().await;
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.transport.kill(ClaudeProcessSignal::Sigkill);
    }
}

fn text(content: &str) -> Value {
    json!({"kind":"text","text":content})
}
fn tool(id: &str, name: &str, input: Value) -> Value {
    json!({"kind":"tool_use","id":id,"name":name,"input":input})
}
fn lifecycle(frame: &Value, id: &str, state: &str) -> bool {
    frame["type"] == "command_lifecycle" && frame["command_uuid"] == id && frame["state"] == state
}
fn replay(frame: &Value, id: &str) -> bool {
    frame["type"] == "user" && frame["uuid"] == id && frame["isReplay"] == true
}
fn strings(messages: &[NativeSourced<ChatMessage>], user: bool) -> Vec<&str> {
    messages
        .iter()
        .filter_map(|row| match &row.value {
            ChatMessage::User(message) if user => Some(message.content.as_str()),
            ChatMessage::Assistant(message) if !user => Some(message.content.as_str()),
            _ => None,
        })
        .collect()
}

async fn scenario(test: impl AsyncFnOnce(&mut Harness)) {
    let _serial = SCRIPTED_CLI.lock().await;
    LocalSet::new()
        .run_until(async {
            let mut harness = Harness::start().await;
            test(&mut harness).await;
            harness.settled().await;
        })
        .await;
}

#[tokio::test]
async fn acknowledges_user_input_containing_a_literal_s_tag() {
    for tag in ["bash-stdout", "local-command-stdout"] {
        scenario(async |h| {
            let prompt = format!("Quote this literal snippet: <{tag}>Synthetic output</{tag}>");
            let reply = "The synthetic snippet was received.";
            h.model.script(vec![text(reply)]).await;
            h.user(INPUT, &prompt, false).await;
            h.lifecycle(INPUT, "started").await;
            let replayed = h
                .until("tagged input replay", |frame, _| replay(frame, INPUT))
                .await;
            let result = h.result_for(INPUT).await;
            h.idle_after(result).await;
            let mut turn = ClaudeTurnState::new(INPUT.into(), 0);
            turn.observe_input(&h.frames[replayed]);
            assert_eq!(
                turn.correlate_result(&h.frames[result]),
                ClaudeResultCorrelation::Input
            );
            assert_eq!(h.frames[result]["is_error"], false);
            assert_eq!(h.frames[result]["result"], reply);
            assert_eq!(h.results().len(), 1);
            let requests = h.model.requests().await;
            assert_eq!(requests.len(), 1);
            assert!(
                requests[0]["lastUserText"]
                    .as_str()
                    .unwrap()
                    .contains(&prompt)
            );
        })
        .await;
    }
}

async fn hold_first(h: &mut Harness, blocks: Vec<Value>) {
    h.model.hold("first", blocks).await;
    h.user(INPUT, "Synthetic original input", false).await;
    h.model.action("requested", "first").await;
}

async fn queue_two(h: &mut Harness, first: &str, second: &str) -> (usize, usize) {
    h.user(FIRST, &format!("{PREFIX}{first}"), true).await;
    h.user(SECOND, &format!("{PREFIX}{second}"), true).await;
    (
        h.lifecycle(FIRST, "queued").await,
        h.lifecycle(SECOND, "queued").await,
    )
}

fn result_ids<'a>(results: &[&'a Value]) -> Vec<Option<&'a str>> {
    results
        .iter()
        .map(|result| result["user_message_uuid"].as_str())
        .collect()
}

#[tokio::test]
async fn queues_following_guidance_before_replay_and_keeps_result_boundaries() {
    scenario(async |h| {
        h.model
            .hold("first", vec![text("Synthetic original reply")])
            .await;
        h.model.script(vec![text("Synthetic steer reply")]).await;
        h.user(INPUT, "Synthetic original input", false).await;
        h.model.action("requested", "first").await;
        let guidance = format!("{PREFIX}Synthetic following guidance");
        h.user(FIRST, &guidance, true).await;
        let queued = h.lifecycle(FIRST, "queued").await;
        h.model.action("release", "first").await;
        let completed = h.lifecycle(FIRST, "completed").await;
        let replayed = h
            .until("guidance replay", |frame, _| replay(frame, FIRST))
            .await;
        let started = h.lifecycle(FIRST, "started").await;
        let result = h.result_for(FIRST).await;
        h.idle_after(completed.max(result)).await;
        assert!(queued < replayed && queued < started);
        assert_eq!(result_ids(&h.results()), [Some(INPUT), Some(FIRST)]);
        let requests = h.model.requests().await;
        assert!(
            requests.last().unwrap()["lastUserText"]
                .as_str()
                .unwrap()
                .contains(&guidance)
        );
    })
    .await;
}

#[tokio::test]
async fn batches_following_guidance_with_trailing_input_j_in_fifo_native_history_order() {
    for trailing in ["", "\n"] {
        scenario(async |h| {
            h.model
                .hold("first", vec![text("Synthetic original reply")])
                .await;
            h.model.script(vec![text("Synthetic batched reply")]).await;
            h.user(INPUT, "Synthetic original input", false).await;
            h.model.action("requested", "first").await;
            let first = format!("Synthetic first guidance{trailing}");
            let second = "Synthetic second guidance";
            let (q1, q2) = queue_two(h, &first, second).await;
            h.model.action("release", "first").await;
            h.lifecycle(SECOND, "completed").await;
            let result = h.result_text("Synthetic batched reply").await;
            h.idle_after(result).await;
            let r1 = h
                .until("first replay", |frame, _| replay(frame, FIRST))
                .await;
            let r2 = h
                .until("second replay", |frame, _| replay(frame, SECOND))
                .await;
            assert!(q1 < r1 && q2 < r1 && r1 < r2);
            assert_eq!(h.frames[result]["user_message_uuid"], SECOND);
            assert_eq!(
                h.frames[result]["user_message_uuids"],
                json!([FIRST, SECOND])
            );
            let mut turn = ClaudeTurnState::new(FIRST.into(), 0);
            turn.observe_input(&h.frames[r1]);
            assert_eq!(
                turn.correlate_result(&h.frames[result]),
                ClaudeResultCorrelation::Input
            );
            let requests = h.model.requests().await;
            let model = requests.last().unwrap()["lastUserText"].as_str().unwrap();
            assert_eq!(model.matches(&format!("{PREFIX}{first}")).count(), 1);
            assert_eq!(model.matches(&format!("{PREFIX}{second}")).count(), 1);
            let first_end = model.find(&first).unwrap() + first.len();
            let second_begin = model.find(&format!("{PREFIX}{second}")).unwrap();
            assert!(
                first_end < second_begin
                    && model[first_end..second_begin].bytes().all(|ch| ch == b'\n')
            );
            let batched = |row: &NativeSourced<Opaque>| {
                row.value["type"] == "user"
                    && row.value["message"]["content"]
                        .as_array()
                        .is_some_and(|blocks| blocks.len() == 2)
            };
            let entries = h.entries(|rows| rows.iter().any(batched)).await;
            let row = entries.into_iter().find(batched).unwrap();
            assert_eq!(
                row.value["message"]["content"],
                json!([
                    {"type":"text","text":format!("{PREFIX}{first}\n")},
                    {"type":"text","text":format!("{PREFIX}{second}")},
                ])
            );
            let projected = convert_claude_entries(&[row]).unwrap();
            assert_eq!(
                strings(&projected, true),
                [format!("{first}\n").as_str(), second]
            );
        })
        .await;
    }
}

#[tokio::test]
async fn delivers_inline_guidance_at_the_tool_boundary_and_persists_queued_attachments() {
    scenario(async |h| {
        h.model
            .hold(
                "first",
                vec![tool(
                    "toolu_inline_protocol",
                    "Bash",
                    json!({"command":"printf %s synthetic-tool-output"}),
                )],
            )
            .await;
        h.model.script(vec![text("Synthetic inline reply")]).await;
        h.user(INPUT, "Synthetic original input", false).await;
        h.model.action("requested", "first").await;
        let first = "Synthetic first inline guidance";
        let second = "Synthetic second inline guidance";
        queue_two(h, first, second).await;
        h.model.action("release", "first").await;
        h.lifecycle(SECOND, "completed").await;
        let result = h.result_for(INPUT).await;
        h.idle_after(result).await;
        assert_eq!(result_ids(&h.results()), [Some(INPUT)]);
        let requests = h.model.requests().await;
        assert_eq!(requests.len(), 2);
        let request = &requests[1];
        assert!(
            request["toolResults"]
                .as_array()
                .unwrap()
                .iter()
                .any(|result| result["toolUseId"] == "toolu_inline_protocol"
                    && result["content"]
                        .as_str()
                        .unwrap()
                        .contains("synthetic-tool-output"))
        );
        let input = request["inputText"].as_str().unwrap();
        assert_eq!(input.matches(&format!("{PREFIX}{first}")).count(), 1);
        assert_eq!(input.matches(&format!("{PREFIX}{second}")).count(), 1);
        assert!(input.find("synthetic-tool-output").unwrap() < input.find(first).unwrap());
        assert!(input.find(first).unwrap() < input.find(second).unwrap());
        let entries = h
            .entries(|rows| {
                rows.iter()
                    .filter(|row| row.value["attachment"]["type"] == "queued_command")
                    .count()
                    >= 2
            })
            .await;
        let prompts: Vec<_> = entries
            .iter()
            .filter(|row| {
                row.value["type"] == "attachment"
                    && row.value["attachment"]["type"] == "queued_command"
            })
            .map(|row| row.value["attachment"]["prompt"].clone())
            .collect();
        assert_eq!(
            json!(prompts),
            json!([[{"type":"text","text":format!("{PREFIX}{first}")}],
            [{"type":"text","text":format!("{PREFIX}{second}")}]])
        );
    })
    .await;
}

#[tokio::test]
async fn deduplicates_queued_native_uuids_without_sampling_replacement_content() {
    scenario(async |h| {
        h.model
            .hold("first", vec![text("Synthetic original reply")])
            .await;
        h.model
            .script(vec![text("Synthetic deduplicated reply")])
            .await;
        h.user(INPUT, "Synthetic original input", false).await;
        h.model.action("requested", "first").await;
        let first = "Synthetic first duplicate guidance";
        let skipped = "Synthetic skipped duplicate guidance";
        h.user(FIRST, &format!("{PREFIX}{first}"), true).await;
        h.user(FIRST, &format!("{PREFIX}{skipped}"), true).await;
        h.lifecycle(FIRST, "queued").await;
        h.model.action("release", "first").await;
        h.lifecycle(FIRST, "completed").await;
        let result = h.result_for(FIRST).await;
        h.idle_after(result).await;
        for state in ["queued", "started"] {
            assert_eq!(
                h.frames
                    .iter()
                    .filter(|frame| lifecycle(frame, FIRST, state))
                    .count(),
                1
            );
        }
        assert_eq!(
            h.frames.iter().filter(|frame| replay(frame, FIRST)).count(),
            1
        );
        let requests = h.model.requests().await;
        let contains = |request: &Value, text| {
            request["userTexts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|input| input.as_str().unwrap().contains(text))
        };
        assert_eq!(
            requests
                .iter()
                .filter(|request| contains(request, first))
                .count(),
            1
        );
        assert!(!requests.iter().any(|request| contains(request, skipped)));
    })
    .await;
}

#[tokio::test]
async fn keeps_prefixed_slash_guidance_on_the_model_input_path() {
    scenario(async |h| {
        h.model
            .hold("first", vec![text("Synthetic original reply")])
            .await;
        h.model.script(vec![text("Synthetic slash reply")]).await;
        h.user(INPUT, "Synthetic original input", false).await;
        h.model.action("requested", "first").await;
        let guidance = format!("{PREFIX}/review Synthetic literal slash");
        h.user(FIRST, &guidance, true).await;
        h.lifecycle(FIRST, "queued").await;
        h.model.action("release", "first").await;
        h.lifecycle(FIRST, "completed").await;
        let result = h.result_for(FIRST).await;
        h.idle_after(result).await;
        let requests = h.model.requests().await;
        assert!(
            requests.last().unwrap()["lastUserText"]
                .as_str()
                .unwrap()
                .contains(&guidance)
        );
    })
    .await;
}

#[tokio::test]
async fn discovers_and_expands_the_built_in_code_review_command() {
    scenario(async |h| {
        h.send(json!({"type":"control_request","request_id":CONTROL,"request":{"subtype":"initialize"}})).await;
        let initialized=h.until("command discovery",|frame,_|frame["type"]=="control_response" &&
            frame["response"]["request_id"]==CONTROL).await;
        let catalog=&h.frames[initialized]["response"]["response"];
        let commands=parse_init_slash_commands(&catalog["commands"],&catalog["skills"]);
        assert!(commands.iter().any(|command|command.name=="code-review"));
        assert!(!commands.iter().any(|command|command.name=="clear"));
        h.model.hold("first",vec![text("Synthetic original reply")]).await;
        h.model.script(vec![text("Synthetic review reply")]).await;
        h.user(INPUT,"Synthetic original input",false).await;
        h.model.action("requested","first").await;
        let invocation="/code-review Synthetic bare slash";
        h.user(FIRST,invocation,true).await;
        h.lifecycle(FIRST,"queued").await;
        h.model.action("release","first").await;
        h.until("review replay",|frame,_|replay(frame,FIRST)).await;
        h.lifecycle(FIRST,"completed").await;
        let result=h.result_for(FIRST).await;
        h.idle_after(result).await;
        let requests=h.model.requests().await;
        assert_eq!(requests.len(),2);
        let expanded=requests[1]["lastUserText"].as_str().unwrap();
        assert!(expanded.contains("Synthetic bare slash"));
        assert!(!expanded.contains(invocation) && !expanded.contains(PREFIX));
        let results=h.results();
        assert_eq!(result_ids(&results),[Some(INPUT),Some(FIRST)]);
        assert!(results.iter().all(|result|result["session_id"]==h.session));
    }).await;
}

#[tokio::test]
async fn reports_the_session_file_of_a_submitted_prompt_before_the_model_is_asked() {
    scenario(async |h| {
        h.send(
            json!({"type":"control_request","request_id":CONTROL,"request":{
                "subtype":"initialize",
                "hooks":{"UserPromptSubmit":[{"hookCallbackIds":["synthetic-transcript-path"]}]}
            }}),
        )
        .await;
        h.until("initialize response", |frame, _| {
            frame["type"] == "control_response" && frame["response"]["request_id"] == CONTROL
        })
        .await;
        h.model
            .script(vec![text("Synthetic acknowledged reply")])
            .await;
        h.user(
            INPUT,
            "Synthetic input that reports its session file",
            false,
        )
        .await;
        let callback = h
            .until("session file callback", |frame, _| {
                frame["type"] == "control_request" && frame["request"]["subtype"] == "hook_callback"
            })
            .await;
        let callback = &h.frames[callback];
        assert_eq!(
            callback["request"]["callback_id"],
            "synthetic-transcript-path"
        );
        assert_eq!(callback["request"]["input"]["session_id"], h.session);
        assert_eq!(
            callback["request"]["input"]["transcript_path"],
            h.history.to_str().unwrap()
        );
        assert!(
            fs::metadata(&h.history).await.is_err(),
            "the first prompt reports its session file before the CLI writes it"
        );
        assert!(h.model.requests().await.is_empty());
        h.send(json!({"type":"control_response","response":{
            "subtype":"success","request_id":callback["request_id"],"response":{}
        }}))
        .await;
        let result = h.result_for(INPUT).await;
        h.idle_after(result).await;
        assert_eq!(h.frames[result]["result"], "Synthetic acknowledged reply");
        assert!(fs::metadata(&h.history).await.unwrap().is_file());
        assert_eq!(h.model.requests().await.len(), 1);
        assert_eq!(
            h.frames
                .iter()
                .filter(|frame| frame["type"] == "control_request"
                    && frame["request"]["subtype"] == "hook_callback")
                .count(),
            1
        );
    })
    .await;
}

#[tokio::test]
async fn reports_queued_steering_uuids_cancelled_by_interrupt() {
    scenario(async |h| {
        hold_first(h, vec![text("Synthetic interrupted reply")]).await;
        h.user(
            FIRST,
            &format!("{PREFIX}Synthetic cancelled steering"),
            true,
        )
        .await;
        h.lifecycle(FIRST, "queued").await;
        h.send(json!({"type":"control_request","request_id":CONTROL,
            "request":{"subtype":"interrupt","cancel_queued":true}}))
            .await;
        let response = h
            .until("interrupt receipt", |frame, _| {
                frame["type"] == "control_response" && frame["response"]["request_id"] == CONTROL
            })
            .await;
        h.model.action("release", "first").await;
        let receipt = &h.frames[response]["response"]["response"];
        assert!(
            receipt["cancelled"]
                .as_array()
                .unwrap()
                .contains(&json!(FIRST))
        );
        assert!(
            !receipt["still_queued"]
                .as_array()
                .unwrap()
                .contains(&json!(FIRST))
        );
        assert!(
            !h.frames
                .iter()
                .any(|frame| lifecycle(frame, FIRST, "started"))
        );
        h.accept_interrupt_exit = true;
    })
    .await;
}

fn background(id: &str, command: &str) -> Value {
    tool(
        id,
        "Bash",
        json!({"command":command,"run_in_background":true}),
    )
}

async fn assert_task_output(h: &mut Harness, id: &str, expected: &str) {
    let finished = |frame: &Value| {
        frame["type"] == "system"
            && frame["subtype"] == "task_notification"
            && frame["status"] == "completed"
            && frame["tool_use_id"] == id
    };
    let index = h
        .until("background task notification", |frame, _| finished(frame))
        .await;
    assert_eq!(h.frames.iter().filter(|frame| finished(frame)).count(), 1);
    let path = h.frames[index]["output_file"].as_str().unwrap();
    assert!(fs::read_to_string(path).await.unwrap().contains(expected));
}

async fn native_with_reply(h: &Harness, reply: &str) -> Vec<NativeSourced<Opaque>> {
    h.entries(|entries| {
        entries
            .iter()
            .any(|row| row.value.to_string().contains(reply))
    })
    .await
}

#[tokio::test]
async fn correlates_s_background_commands_through_provider_idle() {
    for long in [false, true] {
        scenario(async |h| {
            let prompt = "Synthetic background input";
            let launched = "Synthetic background launched";
            let continued = "Synthetic background continued";
            let mut command =
                "while [ ! -f background-release ] && [ -d \"$PWD\" ]; do sleep 0.05; done; "
                    .to_owned();
            if long {
                command.push_str(&format!(
                    ": '{}synthetic-command-middle{}'; ",
                    "x".repeat(700),
                    "x".repeat(700)
                ));
            }
            command.push_str("printf synthetic-background-output");
            h.model
                .script(vec![background("toolu_background_origin", &command)])
                .await;
            h.model.script(vec![text(launched)]).await;
            h.model.script(vec![text(continued)]).await;
            h.user(INPUT, prompt, false).await;
            let initial = h.result_for(INPUT).await;
            h.release_file("background-release").await;
            let continuation = h.result_text(continued).await;
            h.idle_after(continuation).await;
            let results = h.results();
            assert_eq!(result_ids(&results), [Some(INPUT), None]);
            assert!(h.frames[initial].get("origin").is_none());
            assert_eq!(
                h.frames[continuation]["origin"]["kind"],
                "task-notification"
            );
            assert!(
                results
                    .iter()
                    .all(|result| result["session_id"] == h.session)
            );
            assert!(h.frames.iter().any(|frame| {
                frame["type"] == "assistant"
                    && frame["message"]["content"].as_array().is_some_and(|parts| {
                        parts.iter().any(|part| {
                            part["type"] == "tool_use"
                                && part["name"] == "Bash"
                                && part["id"] == "toolu_background_origin"
                                && part["input"]["command"] == command
                        })
                    })
            }));
            let requests = h.model.requests().await;
            assert_eq!(requests.len(), 3);
            assert!(
                !requests[1]["inputText"]
                    .as_str()
                    .unwrap()
                    .contains("<task-notification>")
            );
            assert_eq!(
                requests[2]["inputText"]
                    .as_str()
                    .unwrap()
                    .matches("<task-notification>")
                    .count(),
                1
            );
            if long {
                let notification = requests[2]["lastUserText"].as_str().unwrap();
                assert!(notification.contains("while [ ! -f background-release ]"));
                assert!(notification.contains("printf synthetic-background-output"));
                assert!(!notification.contains("synthetic-command-middle"));
            }
            assert_task_output(h, "toolu_background_origin", "synthetic-background-output").await;
            let entries = native_with_reply(h, continued).await;
            let input = entries
                .iter()
                .find(|row| row.value["uuid"] == INPUT)
                .unwrap();
            assert!(input.value.get("origin").is_none());
            let notification = entries
                .iter()
                .find(|row| {
                    row.value["type"] == "user"
                        && row.value["origin"]["kind"] == "task-notification"
                })
                .unwrap();
            assert_eq!(
                notification.value["origin"],
                h.frames[continuation]["origin"]
            );
            assert!(
                notification.value["message"]["content"]
                    .to_string()
                    .contains("<task-notification>")
            );
            let projected = convert_claude_entries(&entries).unwrap();
            assert_eq!(strings(&projected, true), [prompt]);
            assert!(projected.iter().any(|row| {
                let value = serde_json::to_value(&row.value).unwrap();
                value["type"] == "bash-tool-use"
                    && value["toolId"] == "toolu_background_origin"
                    && value["command"] == command
            }));
        })
        .await;
    }
}

#[tokio::test]
async fn preserves_immediate_background_output_whether_its_notification_folds_or_continues() {
    scenario(async |h| {
        h.model
            .script(vec![background(
                "toolu_immediate_background",
                "printf synthetic-immediate-output",
            )])
            .await;
        h.model.call(json!({"op":"immediate"})).await;
        h.user(INPUT, "Synthetic immediate background input", false)
            .await;
        let settled = h.result_text("Synthetic immediate settled").await;
        h.idle_after(settled).await;
        assert_eq!(h.frames[settled]["is_error"], false);
        assert_eq!(h.frames[settled]["session_id"], h.session);
        let requests = h.model.requests().await;
        assert_eq!(
            requests.last().unwrap()["inputText"]
                .as_str()
                .unwrap()
                .matches("<task-notification>")
                .count(),
            1
        );
        assert_task_output(
            h,
            "toolu_immediate_background",
            "synthetic-immediate-output",
        )
        .await;
    })
    .await;
}

#[tokio::test]
async fn correlates_guidance_consumed_inside_a_task_continuation_without_changing_its_origin() {
    scenario(async |h| {
        let prompt="Synthetic background guidance input";
        let guidance="Synthetic continuation guidance";
        let launched="Synthetic background launched";
        let reply="Synthetic guided continuation reply";
        h.model.script(vec![background("toolu_guided_background",
            "while [ ! -f background-release ] && [ -d \"$PWD\" ]; do sleep 0.05; done; printf synthetic-background-output")]).await;
        h.model.script(vec![text(launched)]).await;
        h.model.hold("continue",vec![tool("toolu_guided_continuation","Bash",json!({"command":"printf synthetic-continuation-output"}))]).await;
        h.model.script(vec![text(reply)]).await;
        h.user(INPUT,prompt,false).await;
        let initial=h.result_for(INPUT).await;
        h.release_file("background-release").await;
        h.model.action("requested","continue").await;
        h.user(FIRST,&format!("{PREFIX}{guidance}"),true).await;
        let queued=h.lifecycle(FIRST,"queued").await;
        h.model.action("release","continue").await;
        let continuation=h.result_text(reply).await;
        h.idle_after(continuation).await;
        assert!(h.frames[initial].get("origin").is_none());
        assert_eq!(h.frames[continuation]["origin"]["kind"],"task-notification");
        assert_eq!(h.frames[continuation]["user_message_uuid"],FIRST);
        assert_eq!(h.frames[continuation]["user_message_uuids"],json!([FIRST]));
        assert_eq!(h.frames[continuation]["is_error"],false);
        assert_eq!(h.frames[continuation]["session_id"],h.session);
        assert_eq!(result_ids(&h.results()),[Some(INPUT),Some(FIRST)]);
        let completed=h.frames.iter().enumerate().filter(|(_,frame)|lifecycle(frame,FIRST,"completed"))
            .map(|(index,_)|index).collect::<Vec<_>>();
        assert_eq!(completed.len(),1);
        assert!(completed[0]<continuation);
        assert!(h.frames[queued+1..completed[0]].iter().any(|frame|replay(frame,FIRST) || lifecycle(frame,FIRST,"started")));
        let requests=h.model.requests().await;
        assert_eq!(requests.last().unwrap()["inputText"].as_str().unwrap().matches(&format!("{PREFIX}{guidance}")).count(),1);
        let entries=native_with_reply(h,reply).await;
        let projected=convert_claude_entries(&entries).unwrap();
        assert_eq!(strings(&projected,true),[prompt,guidance]);
        assert_eq!(strings(&projected,false),[launched,reply]);
    }).await;
}

#[tokio::test]
async fn keeps_a_peer_prompt_folded_at_a_tool_boundary_out_of_reloaded_user_input() {
    scenario(async |h| {
        let prompt = "Synthetic inline peer input";
        h.model.call(json!({"op":"peer","inline":true})).await;
        h.user(INPUT, prompt, false).await;
        h.until("parent tool boundary", |frame, _| {
            frame["type"] == "assistant" && frame.to_string().contains("toolu_parent_gate")
        })
        .await;
        h.model.action("release", "child").await;
        h.model.action("wait", "peer-delivered").await;
        h.release_file("peer-release").await;
        h.result_for(INPUT).await;
        h.model.action("release", "report").await;
        let settled = h.result_text("Synthetic parent settled").await;
        h.idle_after(settled).await;
        let entries = native_with_reply(h, "Synthetic parent settled").await;
        let queued = &entries
            .iter()
            .find(|row| {
                row.value["type"] == "attachment"
                    && row.value["attachment"]["origin"]["kind"] == "peer"
            })
            .unwrap()
            .value["attachment"];
        assert_eq!(queued["type"], "queued_command");
        assert_eq!(queued["commandMode"], "prompt");
        assert_eq!(queued["isMeta"], true);
        assert!(
            queued["prompt"]
                .to_string()
                .contains("Synthetic peer update")
        );
        let projected = convert_claude_entries(&entries).unwrap();
        assert_eq!(strings(&projected, true), [prompt]);
        assert_eq!(
            strings(&projected, false),
            [
                "Synthetic parent launched",
                "Synthetic parent peer reply",
                "Synthetic parent settled"
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn correlates_peer_and_task_continuations_without_inventing_human_input_identities() {
    scenario(async |h| {
        let prompt = "Synthetic peer continuation input";
        h.model.call(json!({"op":"peer","inline":false})).await;
        h.user(INPUT, prompt, false).await;
        let initial = h.result_for(INPUT).await;
        h.model.action("release", "child").await;
        let peer = h.result_text("Synthetic parent peer reply").await;
        h.model.action("release", "report").await;
        let task = h.result_text("Synthetic parent settled").await;
        h.idle_after(task).await;
        assert_eq!(h.frames[initial]["result"], "Synthetic parent launched");
        assert!(h.frames[initial].get("origin").is_none());
        assert_eq!(h.frames[peer]["origin"]["kind"], "peer");
        assert_eq!(h.frames[task]["origin"]["kind"], "task-notification");
        assert!(h.frames[peer].get("user_message_uuid").is_none());
        assert!(h.frames[task].get("user_message_uuid").is_none());
        let results = h.results();
        assert_eq!(
            results,
            [&*h.frames[initial], &*h.frames[peer], &*h.frames[task]]
        );
        assert!(
            results
                .iter()
                .all(|result| result["session_id"] == h.session && result["is_error"] == false)
        );
        let entries = native_with_reply(h, "Synthetic parent settled").await;
        for kind in ["peer", "task-notification"] {
            assert!(
                entries
                    .iter()
                    .any(|row| row.value["type"] == "user" && row.value["origin"]["kind"] == kind)
            );
        }
        let projected = convert_claude_entries(&entries).unwrap();
        assert_eq!(strings(&projected, true), [prompt]);
        assert_eq!(
            strings(&projected, false),
            [
                "Synthetic parent launched",
                "Synthetic parent peer reply",
                "Synthetic parent settled"
            ]
        );
    })
    .await;
}
