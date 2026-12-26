use std::collections::BTreeSet;
use std::fmt::Debug;

use garcon_js::json::{parse, to_string};
use proptest::prelude::*;
use proptest::sample::Index;
use serde::Serialize;
use serde_json::{Value, json};

use crate::chat_types::{ChatMessage, ToolUseChatMessage, parse_chat_message};
use crate::ws_events::{EventKey, ServerWsMessage, parse_server_ws_message};

macro_rules! chat_message_types {
    ($($variant:ident => $tag:literal,)*) => {
        const CHAT_MESSAGE_TYPES: &[&str] = &[$($tag),*];

        fn chat_message_type(message: &ChatMessage) -> &'static str {
            match message {
                $(ChatMessage::$variant(_) => $tag,)*
                ChatMessage::ToolUse(tool) => tool_use_type(tool),
            }
        }
    };
}

macro_rules! tool_use_types {
    ($($variant:ident => $tag:literal,)*) => {
        const TOOL_USE_TYPES: &[&str] = &[$($tag),*];

        fn tool_use_type(tool: &ToolUseChatMessage) -> &'static str {
            match tool {
                $(ToolUseChatMessage::$variant { .. } => $tag,)*
            }
        }
    };
}

macro_rules! event_keys {
    ($($variant:ident,)*) => {
        const EVENT_KEYS: &[EventKey] = &[$(EventKey::$variant),*];

        fn listed_event_key(key: EventKey) -> EventKey {
            match key {
                $(EventKey::$variant => EventKey::$variant,)*
            }
        }
    };
}

chat_message_types! {
    User => "user-message",
    Assistant => "assistant-message",
    AssistantProgress => "assistant-progress",
    CommandOutput => "command-output",
    CommandResult => "command-result",
    Thinking => "thinking",
    ToolResult => "tool-result",
    Error => "error",
    Notice => "transcript-notice",
    CliRow => "cli-row",
    PermissionRequest => "permission-request",
    PermissionResolved => "permission-resolved",
    PermissionCancelled => "permission-cancelled",
    PermissionExpired => "permission-expired",
    Compaction => "compaction",
    AgentSwitch => "agent-switch",
    GarconScriptUpdate => "garcon-script-update",
}

tool_use_types! {
    GarconScript => "garcon-script-tool-use",
    Bash => "bash-tool-use",
    Exec => "exec-tool-use",
    OpenCodeWait => "opencode-wait-tool-use",
    OpenCodeCancel => "opencode-cancel-tool-use",
    Wait => "wait-tool-use",
    Read => "read-tool-use",
    List => "list-tool-use",
    Edit => "edit-tool-use",
    Write => "write-tool-use",
    ApplyPatch => "apply-patch-tool-use",
    Grep => "grep-tool-use",
    Glob => "glob-tool-use",
    WebSearch => "web-search-tool-use",
    WebFetch => "web-fetch-tool-use",
    TodoWrite => "todo-write-tool-use",
    TodoRead => "todo-read-tool-use",
    BackgroundTask => "background-task-tool-use",
    AgentMessage => "agent-message-tool-use",
    Task => "task-tool-use",
    CodexSubagent => "codex-subagent-tool-use",
    WriteStdin => "write-stdin-tool-use",
    Schedule => "schedule-tool-use",
    UpdatePlan => "update-plan-tool-use",
    EnterPlanMode => "enter-plan-mode-tool-use",
    AntigravityEnterPlanMode => "antigravity-enter-plan-mode-tool-use",
    AntigravityExitPlanMode => "antigravity-exit-plan-mode-tool-use",
    ExitPlanMode => "exit-plan-mode-tool-use",
    AskUserQuestion => "ask-user-question-tool-use",
    CursorCreatePlan => "cursor-create-plan-tool-use",
    AmpFinder => "amp-finder-tool-use",
    AmpOracle => "amp-oracle-tool-use",
    AmpLibrarian => "amp-librarian-tool-use",
    AmpSkill => "amp-skill-tool-use",
    AmpMermaid => "amp-mermaid-tool-use",
    AmpHandoff => "amp-handoff-tool-use",
    AmpLookAt => "amp-look-at-tool-use",
    AmpFindThread => "amp-find-thread-tool-use",
    AmpReadThread => "amp-read-thread-tool-use",
    AmpTaskList => "amp-task-list-tool-use",
    PiToolSearch => "pi-tool-search-tool-use",
    ClaudeToolSearch => "claude-tool-search-tool-use",
    ClaudeMonitor => "claude-monitor-tool-use",
    FxShell => "fx-shell-tool-use",
    FxMonitor => "fx-monitor-tool-use",
    FxSubagent => "fx-subagent-tool-use",
    FxVision => "fx-vision-tool-use",
    FxInstallSkill => "fx-install-skill-tool-use",
    External => "external-tool-use",
    Mcp => "mcp-tool-use",
    RequestPermissions => "request-permissions-tool-use",
    Unknown => "unknown-tool-use",
}

event_keys! {
    ChatMessages,
    ChatSubscribed,
    ChatTranscriptReplaced,
    ChatTransientFeedMutation,
    ChatReloadProgress,
    ChatReloaded,
    AgentRunFinished,
    AgentRunFailed,
    ChatSessionCreated,
    ChatProjectPathUpdated,
    ChatSessionStopped,
    ChatProcessingUpdated,
    ChatActivityUpdated,
    ChatExecutionControlUpdated,
    ChatOperationalNotice,
    ChatTitleUpdated,
    ChatSessionDeleted,
    ChatReadUpdatedV1,
    ChatListRefreshRequested,
    ChatBoardsInvalidated,
    SettingsChanged,
    ApiProvidersInvalidated,
    ExecutorsChanged,
    ScheduledPromptsInvalidated,
    SnippetsInvalidated,
    PreamblesInvalidated,
    ChatPreamblesInvalidated,
    ChatScriptPermissionsInvalidated,
    ReconnectState,
    WsFault,
    WsPong,
    ClientRequestError,
    TicketsInvalidated,
    WorkflowsInvalidated,
    TranscriptSearchStatus,
}

fn seeds(kind: &str) -> Vec<Value> {
    let seeds = parse(include_str!("../tests/fixtures/message-seeds.json")).unwrap();
    seeds[kind].as_array().unwrap().clone()
}

fn chat_message(value: &Value) -> Option<ChatMessage> {
    parse_chat_message(value).ok().flatten()
}

fn server_ws_message(value: &Value) -> Option<ServerWsMessage> {
    parse_server_ws_message(value).ok().flatten()
}

#[derive(Clone, Debug)]
enum Edit {
    Replace(Value),
    Remove,
    Insert(String, Value),
}

fn edge_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        prop::sample::select(vec![
            Value::Null,
            json!(true),
            json!(false),
            json!(0),
            json!(-1),
            json!(1.5),
            json!(1e21),
            json!(9_007_199_254_740_993_u64),
            json!(""),
            json!(" "),
            json!("x"),
            json!("local"),
            json!("chat-1"),
            json!("2026-01-01T00:00:00.000Z"),
        ]),
        prop::collection::vec(any::<char>(), 0..4)
            .prop_map(|characters| Value::String(characters.into_iter().collect())),
    ];
    leaf.prop_recursive(2, 6, 2, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..2).prop_map(Value::Array),
            prop::collection::vec(("[a-z]{1,3}", inner), 0..2)
                .prop_map(|entries| Value::Object(entries.into_iter().collect())),
        ]
    })
}

fn inserted_key() -> impl Strategy<Value = String> {
    prop_oneof!["[a-zA-Z]{1,12}", "0|[1-9][0-9]{0,2}|4294967294|4294967295"]
        .prop_filter("not the type field", |key| key != "type")
}

fn edit() -> impl Strategy<Value = (Vec<Index>, Edit)> {
    let edit = prop_oneof![
        3 => edge_value().prop_map(Edit::Replace),
        2 => Just(Edit::Remove),
        1 => (inserted_key(), edge_value()).prop_map(|(key, value)| Edit::Insert(key, value)),
    ];
    (prop::collection::vec(any::<Index>(), 1..5), edit)
}

enum Step {
    Key(String),
    Item(usize),
}

fn target(root: &Value, path: &[Index]) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut node = root;
    for index in path {
        match node {
            Value::Object(map) => {
                let keys: Vec<&String> = map
                    .keys()
                    .filter(|key| !(steps.is_empty() && key.as_str() == "type"))
                    .collect();
                if keys.is_empty() {
                    break;
                }
                let key = keys[index.index(keys.len())];
                node = &map[key];
                steps.push(Step::Key(key.clone()));
            }
            Value::Array(items) if !items.is_empty() => {
                let at = index.index(items.len());
                node = &items[at];
                steps.push(Step::Item(at));
            }
            _ => break,
        }
    }
    steps
}

fn node_at<'a>(root: &'a Value, steps: &[Step]) -> &'a Value {
    steps.iter().fold(root, |node, step| match step {
        Step::Key(key) => &node[key.as_str()],
        Step::Item(at) => &node[*at],
    })
}

fn node_at_mut<'a>(root: &'a mut Value, steps: &[Step]) -> &'a mut Value {
    steps.iter().fold(root, |node, step| match step {
        Step::Key(key) => &mut node[key.as_str()],
        Step::Item(at) => &mut node[*at],
    })
}

fn apply(root: &mut Value, path: &[Index], edit: &Edit) {
    let steps = target(root, path);
    match edit {
        Edit::Replace(value) => {
            if !steps.is_empty() {
                *node_at_mut(root, &steps) = value.clone();
            }
        }
        Edit::Remove => {
            if let Some((last, parent)) = steps.split_last() {
                match (node_at_mut(root, parent), last) {
                    (Value::Object(map), Step::Key(key)) => {
                        map.shift_remove(key);
                    }
                    (Value::Array(items), Step::Item(at)) => {
                        items.remove(*at);
                    }
                    _ => {}
                }
            }
        }
        Edit::Insert(key, value) => {
            let depth = (0..=steps.len())
                .rev()
                .find(|&depth| node_at(root, &steps[..depth]).is_object())
                .unwrap_or(0);
            if let Value::Object(map) = node_at_mut(root, &steps[..depth]) {
                map.insert(key.clone(), value.clone());
            }
        }
    }
}

fn edited(seed: &Value, edits: &[(Vec<Index>, Edit)]) -> Value {
    let mut input = seed.clone();
    for (path, edit) in edits {
        apply(&mut input, path, edit);
    }
    input
}

fn reads_back<M: Serialize + PartialEq + Debug>(
    parse_message: impl Fn(&Value) -> Option<M>,
    input: &Value,
) -> Result<(), TestCaseError> {
    let Some(message) = parse_message(input) else {
        return Ok(());
    };
    let text = to_string(&message).unwrap();
    let reread = parse_message(&parse(&text).unwrap());
    prop_assert_eq!(reread.as_ref(), Some(&message), "{} wrote {}", input, text);
    prop_assert_eq!(to_string(&reread).unwrap(), text);
    Ok(())
}

#[test]
fn the_seeds_cover_every_message_type() {
    let chat: BTreeSet<&str> = seeds("chatMessages")
        .iter()
        .map(|seed| chat_message_type(&chat_message(seed).unwrap()))
        .collect();
    for tag in CHAT_MESSAGE_TYPES.iter().chain(TOOL_USE_TYPES) {
        assert!(chat.contains(tag), "no seed for {tag}");
    }
    let events: Vec<EventKey> = seeds("serverWsMessages")
        .iter()
        .map(|seed| server_ws_message(seed).unwrap().event_key())
        .collect();
    for &key in EVENT_KEYS {
        assert!(
            events.contains(&listed_event_key(key)),
            "no seed for {key:?}"
        );
    }
}

#[test]
fn every_seed_is_an_accepted_message_that_reads_back() {
    for seed in seeds("chatMessages") {
        let message = chat_message(&seed).unwrap_or_else(|| panic!("{seed}"));
        if let ChatMessage::ToolUse(tool) = &message {
            assert_eq!(tool_use_type(tool), tool.message_type());
        }
        reads_back(chat_message, &seed).unwrap();
    }
    for seed in seeds("serverWsMessages") {
        assert!(server_ws_message(&seed).is_some(), "{seed}");
        reads_back(server_ws_message, &seed).unwrap();
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    #[test]
    fn an_accepted_chat_message_reads_back_from_what_it_writes(
        seed in prop::sample::select(seeds("chatMessages")),
        edits in prop::collection::vec(edit(), 1..=2),
    ) {
        reads_back(chat_message, &edited(&seed, &edits))?;
    }

    #[test]
    fn an_accepted_server_ws_message_reads_back_from_what_it_writes(
        seed in prop::sample::select(seeds("serverWsMessages")),
        edits in prop::collection::vec(edit(), 1..=2),
    ) {
        reads_back(server_ws_message, &edited(&seed, &edits))?;
    }
}
