use std::{collections::BTreeSet, fs, process::Command, sync::LazyLock};

use garcon_agent_codex::app_server::{
    approvals::{build_approval_message, build_approval_response, create_pending_approval},
    converter::{convert_codex_app_server_item, convert_codex_app_server_live_item},
    protocol::{
        JsonRpcId, JsonRpcServerRequest, parse_thread_items_list_response,
        parse_thread_turns_list_response,
    },
};
use garcon_contract::{
    chat_command_contracts::PermissionDecisionPayload,
    chat_types::{ChatMessage, parse_chat_message},
};
use garcon_js::{
    clock::ManualClock,
    json::{Opaque, from_slice},
};
use serde_json::{Value, json};

use crate::pinned_codex;

const TS: &str = "2026-10-01T00:00:00.000Z";

static SCHEMAS: LazyLock<(Value, Value)> = LazyLock::new(|| {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(pinned_codex::binary())
        .args([
            "app-server",
            "generate-json-schema",
            "--experimental",
            "--out",
        ])
        .arg(dir.path())
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", dir.path())
        .env("CODEX_HOME", dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let read = |name| {
        let schema: Value = from_slice(&fs::read(dir.path().join(name)).unwrap()).unwrap();
        schema["definitions"].clone()
    };
    (
        read("codex_app_server_protocol.v2.schemas.json"),
        read("CommandExecutionRequestApprovalParams.json"),
    )
});

static ITEM_FIELDS: LazyLock<Value> = LazyLock::new(|| {
    json!({
        "userMessage":{"content":[{"type":"text","text":"Synthetic input."}]},
        "hookPrompt":{"fragments":[]},
        "agentMessage":{"text":"Synthetic answer."},
        "functionCallOutput":{"name":"lookup","namespace":null,"output":"Synthetic result."},
        "plan":{"text":"Synthetic plan."},
        "reasoning":{"summary":["Synthetic reasoning."],"content":[]},
        "commandExecution":{"command":"printf synthetic","cwd":"/synthetic","status":"completed",
            "commandActions":[],"aggregatedOutput":"synthetic","exitCode":0},
        "fileChange":{"changes":[],"status":"completed"},
        "mcpToolCall":{"server":"synthetic","tool":"lookup","status":"completed","arguments":{},"result":null},
        "dynamicToolCall":{"tool":"lookup","namespace":null,"status":"completed","arguments":{},"contentItems":[],"success":true},
        "collabAgentToolCall":{"tool":"spawnAgent","status":"completed","senderThreadId":"root","receiverThreadIds":["child"],"agentsStates":{}},
        "subAgentActivity":{"kind":"completed","agentThreadId":"child","agentPath":"/root/worker"},
        "webSearch":{"query":"synthetic","action":null},
        "imageView":{"path":"/synthetic/image.png"},
        "sleep":{"durationMs":1},
        "imageGeneration":{"status":"completed","result":"synthetic"},
        "enteredReviewMode":{"review":"Synthetic review."},
        "exitedReviewMode":{"review":"Synthetic review."},
        "contextCompaction":{},
    })
});

fn variants(schema: &Value) -> &[Value] {
    schema["oneOf"].as_array().unwrap()
}

fn enum_values(schema: &Value) -> impl Iterator<Item = &str> {
    schema["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
}

fn variants_of<'a>(schema: &'a Value, field: &'a str) -> impl Iterator<Item = &'a str> {
    variants(schema)
        .iter()
        .flat_map(move |variant| enum_values(&variant["properties"][field]))
}

fn variant<'a>(schema: &'a Value, kind: &str) -> &'a Value {
    variants(schema)
        .iter()
        .find(|variant| enum_values(&variant["properties"]["type"]).any(|value| value == kind))
        .unwrap()
}

fn required_alternatives(schema: &Value) -> Vec<Value> {
    schema["anyOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|variant| variant["required"].clone())
        .collect()
}

fn item(kind: &str, fields: Value) -> Value {
    let mut item = json!({"type":kind,"id":format!("synthetic-{kind}")});
    if let Some(defaults) = ITEM_FIELDS[kind].as_object() {
        item.as_object_mut().unwrap().extend(defaults.clone());
    }
    item.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    item
}

fn assert_round_trip(message: &ChatMessage) -> Value {
    let value = from_slice(&serde_json::to_vec(message).unwrap()).unwrap();
    assert_eq!(parse_chat_message(&value).unwrap().as_ref(), Some(message));
    value
}

fn decode_item(item: &Value) -> Value {
    let data = parse_thread_items_list_response(&json!({
        "data":[{"turnId":"synthetic-turn","item":item}],"nextCursor":null,"backwardsCursor":null,
    }))
    .unwrap()
    .data;
    let decoded = &data[0].item;
    let wire: Value = from_slice(&serde_json::to_vec(decoded).unwrap()).unwrap();
    assert_eq!(&wire, item);
    decoded.payload().clone()
}

fn assert_invalid_item(item: Value, detail: &str) {
    let failure = parse_thread_items_list_response(&json!({
        "data":[{"turnId":"synthetic-turn","item":item}],"nextCursor":null,"backwardsCursor":null,
    }))
    .unwrap_err();
    assert!(failure.to_string().contains(detail), "{item}: {failure}");
}

fn assert_turn(status: &str, view: &str, error: &Value, items: &[Value]) {
    let turn = json!({
        "id":"synthetic-turn","items":items,"itemsView":view,"status":status,"error":error,
        "startedAt":null,"completedAt":null,"durationMs":null,
    });
    let result = parse_thread_turns_list_response(&json!({
        "data":[turn],"nextCursor":null,"backwardsCursor":null,
    }))
    .unwrap();
    assert_eq!(
        from_slice::<Value>(&serde_json::to_vec(&result.data).unwrap()).unwrap(),
        json!([turn])
    );
}

#[test]
fn strictly_decodes_and_converts_every_published_thread_item_variant() {
    let kinds = variants_of(&SCHEMAS.0["ThreadItem"], "type").collect::<BTreeSet<_>>();
    let fixture_kinds = ITEM_FIELDS
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    assert_eq!(kinds, fixture_kinds);
    for kind in kinds {
        assert_no_unknown_tool(&decode_item(&item(kind, json!({}))));
    }
    assert_invalid_item(
        item("futureItem", json!({})),
        "Unsupported Codex thread item type",
    );
}

fn assert_no_unknown_tool(item: &Value) {
    for message in convert_codex_app_server_item(item, TS) {
        let message: Value = from_slice(&serde_json::to_vec(&message).unwrap()).unwrap();
        assert_ne!(message["type"], "unknown-tool-use", "{item}");
    }
}

#[test]
fn decodes_published_collaboration_tools_statuses_and_late_child_activities() {
    let defs = &SCHEMAS.0;
    let mut states = json!({});
    let mut expected = json!({});
    for status in enum_values(&defs["CollabAgentStatus"]) {
        states[status] = json!({"status":status,"message":null});
        expected[status] = json!({"status":status});
    }
    for tool in enum_values(&defs["CollabAgentTool"]) {
        for status in enum_values(&defs["CollabAgentToolCallStatus"]) {
            let input = decode_item(&item(
                "collabAgentToolCall",
                json!({"tool":tool,"status":status,"agentsStates":states}),
            ));
            let message =
                serde_json::to_value(&convert_codex_app_server_item(&input, TS)[0]).unwrap();
            assert_eq!(message["type"], "codex-subagent-tool-use");
            assert_eq!(message["details"]["agentStates"], expected);
        }
    }
    for kind in enum_values(&defs["SubAgentActivityKind"]) {
        let input = decode_item(&item("subAgentActivity", json!({"kind":kind})));
        let message = serde_json::to_value(&convert_codex_app_server_item(&input, TS)[0]).unwrap();
        assert_eq!(message["type"], "codex-subagent-tool-use");
    }
}

#[test]
fn preserves_optional_lifecycle_times_on_every_published_item_variant() {
    let properties = SCHEMAS.0["ThreadItem"]["properties"].as_object().unwrap();
    let fields: BTreeSet<_> = properties.keys().map(String::as_str).collect();
    assert_eq!(fields, BTreeSet::from(["completedAtMs", "startedAtMs"]));
    for kind in ITEM_FIELDS.as_object().unwrap().keys() {
        let base = decode_item(&item(kind, json!({})));
        let expected = convert_codex_app_server_item(&base, TS);
        assert_no_unknown_tool(&base);
        for times in [
            json!({"startedAtMs":null,"completedAtMs":null}),
            json!({"startedAtMs":1790000000000_i64,"completedAtMs":1790000001000_i64}),
        ] {
            let input = decode_item(&item(kind, times));
            assert_eq!(convert_codex_app_server_item(&input, TS), expected);
        }
    }
    for field in fields {
        for value in [
            json!("synthetic"),
            json!(true),
            json!({}),
            json!([]),
            json!(1.5),
        ] {
            assert_invalid_item(item("contextCompaction", json!({(field):value})), field);
        }
    }
}

#[test]
fn decodes_both_generated_image_representations_without_dropping_stored_file_references() {
    let schema = variant(&SCHEMAS.0["ThreadItem"], "imageGeneration");
    assert_eq!(schema["properties"]["imageMetadata"]["type"], "object");
    assert_eq!(
        required_alternatives(schema),
        [json!(["fileId"]), json!(["result"])]
    );
    assert_eq!(
        schema["properties"]["generationId"]["type"],
        json!(["string", "null"])
    );
    for (fields, expected) in [
        (
            json!({"result":"synthetic-image"}),
            json!({"raw":"synthetic-image"}),
        ),
        (
            json!({"fileId":"synthetic-file"}),
            json!({"fileId":"synthetic-file","savedPath":"/synthetic/image.png"}),
        ),
        (
            json!({"fileId":"synthetic-file","result":""}),
            json!({"fileId":"synthetic-file","savedPath":"/synthetic/image.png"}),
        ),
    ] {
        let mut input = item(
            "imageGeneration",
            json!({
                "revisedPrompt":null,"savedPath":"/synthetic/image.png",
                "inputImages":[{"path":"synthetic/input.png","sha256":"ab".repeat(32)}],
                "imageMetadata":{"synthetic":["opaque",null,2]},
                "generationId":"synthetic-generation",
            }),
        );
        input.as_object_mut().unwrap().remove("result");
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let messages = convert_codex_app_server_item(&decode_item(&input), TS);
        let [message] = messages.as_slice() else {
            panic!("{messages:?}");
        };
        let wire = assert_round_trip(message);
        assert_eq!(wire["type"], "tool-result");
        assert_eq!(wire["content"], expected);
    }
    assert!(
        decode_item(&item("imageGeneration", json!({"savedPath":null})))["savedPath"].is_null()
    );
    for fields in [
        json!({}),
        json!({"fileId":null}),
        json!({"fileId":3}),
        json!({"result":3}),
        json!({"fileId":"synthetic-file","result":3}),
        json!({"result":"synthetic","savedPath":3}),
        json!({"result":"synthetic","generationId":3}),
        json!({"result":"synthetic","imageMetadata":null}),
        json!({"result":"synthetic","imageMetadata":[]}),
        json!({"result":"synthetic","inputImages":{}}),
        json!({"result":"synthetic","inputImages":[{"path":3,"sha256":"synthetic"}]}),
        json!({"result":"synthetic","inputImages":[{"path":"/synthetic/input.png","sha256":3}]}),
    ] {
        let mut input = item("imageGeneration", json!({}));
        input.as_object_mut().unwrap().remove("result");
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        assert_invalid_item(input, "Invalid");
    }
}

#[test]
fn strictly_decodes_every_published_error_discriminator() {
    let defs = &SCHEMAS.0;
    let mut errors = Vec::new();
    for schema in defs["CodexErrorInfo"]["anyOf"].as_array().unwrap() {
        if let Some(values) = schema["enum"].as_array() {
            errors.extend_from_slice(values);
        } else if let Some(properties) = schema["properties"].as_object() {
            for key in properties.keys() {
                if key == "activeTurnNotSteerable" {
                    errors.extend(
                        enum_values(&defs["NonSteerableTurnKind"])
                            .map(|kind| json!({(key):{"turnKind":kind}})),
                    );
                } else {
                    errors.push(json!({(key):{"httpStatusCode":429}}));
                }
            }
        }
    }
    assert!(errors.contains(&json!("bioPolicy")));
    for kind in [
        "apiKeySpendLimitExceeded",
        "projectSpendLimitExceeded",
        "organizationSpendLimitExceeded",
        "gatewaySpendLimitExceeded",
    ] {
        assert!(errors.contains(&json!(kind)), "{kind}");
    }
    for info in errors {
        assert_turn(
            "failed",
            "notLoaded",
            &json!({"message":"Synthetic failure.","codexErrorInfo":info,"additionalDetails":null}),
            &[],
        );
    }
}

#[test]
fn decodes_all_published_turn_statuses_item_views_and_message_phases() {
    let defs = &SCHEMAS.0;
    for status in enum_values(&defs["TurnStatus"]) {
        for view in variants(&defs["TurnItemsView"])
            .iter()
            .flat_map(enum_values)
        {
            assert_turn(status, view, &Value::Null, &[]);
        }
    }
    for phase in variants(&defs["MessagePhase"]).iter().flat_map(enum_values) {
        let input = decode_item(&item("agentMessage", json!({"phase":phase})));
        assert!(matches!(
            convert_codex_app_server_item(&input, TS).as_slice(),
            [ChatMessage::Assistant(_)]
        ));
    }
}

#[test]
fn paginated_turns_keep_the_native_id_separate_from_the_client_id_and_metadata_cursor() {
    let defs = &SCHEMAS.0;
    assert_eq!(
        defs["ThreadTurnsListResponse"]["properties"]["data"]["items"]["$ref"],
        "#/definitions/ThreadListTurn"
    );
    let shell = &defs["ThreadListTurn"]["properties"];
    assert_eq!(shell["clientTurnId"]["type"], json!(["string", "null"]));
    let mut page = json!({"data":[{
        "id":"native-turn","items":[],"status":"completed","itemsView":"notLoaded",
        "metadata":{"data":[],"nextCursor":"metadata-only"}
    }],"nextCursor":"turn-page","backwardsCursor":null,"itemsRevision":"revision-only"});
    for value in [None, Some(Value::Null), Some(json!("client-turn"))] {
        if let Some(value) = &value {
            page["data"][0]["clientTurnId"] = value.clone();
        }
        let parsed = parse_thread_turns_list_response(&page).unwrap();
        let native = serde_json::to_value(&parsed.data[0]).unwrap();
        assert_eq!(native["id"], "native-turn");
        assert_eq!(native.get("clientTurnId"), value.as_ref());
        assert_eq!(parsed.next_cursor.as_deref(), Some("turn-page"));
    }
    page["data"][0]["clientTurnId"] = json!(42);
    assert!(
        parse_thread_turns_list_response(&page)
            .unwrap_err()
            .to_string()
            .contains("clientTurnId")
    );
}

#[test]
fn validates_assistant_file_environment_without_retargeting_messages() {
    assert_eq!(
        SCHEMAS.0["MessageFileEnvironment"]["required"],
        json!(["environmentId", "workspaceRoots"])
    );
    let expected = convert_codex_app_server_item(&item("agentMessage", json!({})), TS);
    for environment in [
        Value::Null,
        json!({"environmentId":"synthetic","workspaceRoots":[]}),
        json!({"environmentId":"synthetic","workspaceRoots":["/project"],"cwd":null}),
        json!({"environmentId":"synthetic","workspaceRoots":["/project"],"cwd":"/project/src"}),
    ] {
        let input = decode_item(&item(
            "agentMessage",
            json!({"fileEnvironment":environment}),
        ));
        assert_eq!(convert_codex_app_server_item(&input, TS), expected);
        assert_eq!(
            convert_codex_app_server_live_item(&input, TS, None),
            expected
        );
    }
    for environment in [
        json!("local"),
        json!({"workspaceRoots":[]}),
        json!({"environmentId":"synthetic"}),
        json!({"environmentId":1,"workspaceRoots":[]}),
        json!({"environmentId":"synthetic","workspaceRoots":[null]}),
        json!({"environmentId":"synthetic","workspaceRoots":[],"cwd":false}),
    ] {
        assert_invalid_item(
            item("agentMessage", json!({"fileEnvironment":environment})),
            "fileEnvironment",
        );
    }
}

#[test]
fn validates_function_output_metadata_without_changing_tool_results() {
    let expected = convert_codex_app_server_item(&item("functionCallOutput", json!({})), TS);
    for kind in enum_values(&SCHEMAS.0["FunctionCallOutputKind"])
        .map(Some)
        .chain([None])
    {
        for steer in [false, true] {
            let input = decode_item(&item(
                "functionCallOutput",
                json!({"kind":kind,"isSteer":steer}),
            ));
            assert_eq!(convert_codex_app_server_item(&input, TS), expected);
            assert_eq!(
                convert_codex_app_server_live_item(&input, TS, None),
                expected
            );
        }
    }
    for kind in [json!("unknown"), json!(["toolResult"]), json!(1)] {
        assert_invalid_item(item("functionCallOutput", json!({"kind":kind})), "kind");
    }
    for steer in [Value::Null, json!("false"), json!(1)] {
        assert_invalid_item(
            item("functionCallOutput", json!({"isSteer":steer})),
            "isSteer",
        );
    }
}

#[test]
fn decodes_all_published_function_output_content_types_and_image_details() {
    let fixtures = json!({
        "input_text":{"text":"Synthetic result."},
        "input_image":{"image_url":"https://example.invalid/synthetic.png"},
        "input_audio":{"audio_url":"https://example.invalid/synthetic.wav"},
        "encrypted_content":{"encrypted_content":"synthetic"},
    });
    let defs = &SCHEMAS.0;
    let schema = &defs["FunctionCallOutputContentItem"];
    let kinds = variants_of(schema, "type").collect::<BTreeSet<_>>();
    assert_eq!(
        kinds,
        fixtures
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>()
    );
    assert_eq!(
        required_alternatives(variant(schema, "input_image")),
        [json!(["image_url"]), json!(["file_id"])]
    );
    assert_invalid_item(
        item(
            "functionCallOutput",
            json!({"output":[{"type":"input_image","file_id":"synthetic-file"}]}),
        ),
        "image_url",
    );
    let output: Vec<_> = kinds
        .into_iter()
        .map(|kind| {
            let mut output = fixtures[kind].clone();
            output["type"] = json!(kind);
            output
        })
        .collect();
    for detail in enum_values(&defs["ImageDetail"]) {
        let mut output = output.clone();
        output.push(json!({"type":"input_image","image_url":fixtures["input_image"]["image_url"],"detail":detail}));
        let input = decode_item(&item("functionCallOutput", json!({"output":output})));
        assert!(matches!(
            convert_codex_app_server_item(&input, TS).as_slice(),
            [ChatMessage::ToolResult(_)]
        ));
    }
}

#[test]
fn preserves_inline_and_file_backed_function_audio_outputs() {
    let defs = &SCHEMAS.0;
    let raw = variant(&defs["ContentItem"], "input_audio");
    let user = variant(&defs["UserInput"], "audio");
    let audio = variant(&defs["FunctionCallOutputContentItem"], "input_audio");
    let alternatives = [json!(["audio_url"]), json!(["file_id"])];
    assert_eq!(required_alternatives(raw), alternatives);
    assert_eq!(required_alternatives(audio), alternatives);
    assert_eq!(
        required_alternatives(user),
        [json!(["url"]), json!(["fileId"])]
    );
    assert_eq!(audio["required"], json!(["type"]));
    for output in [
        json!([{"type":"input_audio","audio_url":"https://example.invalid/synthetic.wav"}]),
        json!([{"type":"input_audio","file_id":"synthetic-audio-file"}]),
    ] {
        let input = decode_item(&item("functionCallOutput", json!({"output":output})));
        let messages = convert_codex_app_server_item(&input, TS);
        let [message] = messages.as_slice() else {
            panic!("{messages:?}");
        };
        let wire = assert_round_trip(message);
        assert_eq!(wire["type"], "tool-result");
        assert_eq!(wire["content"], json!({"items":output}));
    }
    for fields in [
        json!({}),
        json!({"audio_url":null}),
        json!({"audio_url":3}),
        json!({"file_id":null}),
        json!({"file_id":3}),
        json!({"file_id":"synthetic-audio-file","audio_url":3}),
        json!({"audio_url":"https://example.invalid/synthetic.wav","file_id":3}),
    ] {
        let mut entry = fields;
        entry["type"] = json!("input_audio");
        assert_invalid_item(
            item("functionCallOutput", json!({"output":[entry]})),
            "Invalid",
        );
    }
}

#[test]
fn requires_complete_history_item_output_instead_of_importing_deferred_placeholders() {
    assert_eq!(
        SCHEMAS.0["ThreadItemsListResponse"]["properties"]["data"]["items"]["$ref"],
        "#/definitions/ThreadListEntry"
    );
    assert_eq!(
        SCHEMAS.0["ThreadListEntry"]["properties"]["outputDeferred"]["type"],
        "boolean"
    );
    let image = json!({"type":"image","imageRef":{"turnId":"synthetic-turn","itemId":"synthetic-userMessage","index":0}});
    assert_invalid_item(item("userMessage", json!({"content":[image]})), "imageRef");
    let input = item("contextCompaction", json!({}));
    let entry =
        |deferred| json!({"turnId":"synthetic-turn","item":input,"outputDeferred":deferred});
    let response = |deferred| json!({"data":[entry(deferred)]});
    let decoded = parse_thread_items_list_response(&response(json!(false))).unwrap();
    assert_eq!(
        serde_json::to_value(decoded.data).unwrap(),
        json!([{"turnId":"synthetic-turn","item":input}])
    );
    for deferred in [
        json!(true),
        Value::Null,
        json!("false"),
        json!(0),
        json!({}),
    ] {
        let error = parse_thread_items_list_response(&response(deferred)).unwrap_err();
        assert!(error.to_string().contains("outputDeferred"), "{error}");
    }
}

#[test]
fn decodes_moderation_metadata_without_interpreting_provider_owned_display_instructions() {
    let defs = &SCHEMAS.0;
    let agent = variant(&defs["ThreadItem"], "agentMessage");
    assert_eq!(
        agent["properties"]["moderation"]["anyOf"][0]["$ref"],
        "#/definitions/AgentMessageModeration"
    );
    assert_eq!(
        defs["AgentMessageModeration"]["required"],
        json!(["moderated"])
    );
    assert_eq!(
        defs["AgentMessageModeration"]["properties"]["moderated"]["type"],
        "boolean"
    );
    assert_eq!(
        defs["AgentMessageModeration"]["properties"]["display"]["anyOf"],
        json!([
            {"$ref":"#/definitions/AgentMessageDisplay"},{"type":"null"},
        ])
    );
    let display = &defs["AgentMessageDisplay"];
    assert!(variants_of(display, "mode").eq(["show", "hide", "block"]));
    let [show, hide, block] = variants(display) else {
        panic!("{display}");
    };
    assert_eq!(
        show["required"],
        json!(["mode", "trustedContacts", "version"])
    );
    assert_eq!(hide["required"], json!(["mode", "replacement", "version"]));
    assert_eq!(block["required"], json!(["mode", "reason", "version"]));
    for variant in variants(display) {
        assert_eq!(variant["properties"]["version"]["enum"], json!([1]));
    }
    assert_eq!(
        show["properties"]["trustedContacts"]["$ref"],
        "#/definitions/TrustedContacts"
    );
    assert_eq!(
        show["properties"]["annotation"]["anyOf"],
        json!([
            {"$ref":"#/definitions/AnswerAnnotation"},{"type":"null"},
        ])
    );
    assert_eq!(
        hide["properties"]["replacement"]["$ref"],
        "#/definitions/AnswerReplacement"
    );
    assert_eq!(
        block["properties"]["reason"]["$ref"],
        "#/definitions/BlockReason"
    );
    let annotation = &defs["AnswerAnnotation"];
    assert!(variants_of(annotation, "kind").eq(["wellbeingHelpline"]));
    assert_eq!(
        variants(annotation)[0]["required"],
        json!(["kind", "subject"])
    );
    assert_eq!(
        variants(annotation)[0]["properties"]["subject"]["$ref"],
        "#/definitions/HelplineSubject"
    );
    let replacement = &defs["AnswerReplacement"];
    assert!(variants_of(replacement, "kind").eq(["wellbeingPromptHelpline"]));
    assert_eq!(variants(replacement)[0]["required"], json!(["kind"]));
    let reason = &defs["BlockReason"];
    assert!(variants_of(reason, "kind").eq(["protection", "cyber"]));
    let [protection, cyber] = variants(reason) else {
        panic!("{reason}");
    };
    assert_eq!(protection["required"], json!(["kind", "protectionType"]));
    assert_eq!(cyber["required"], json!(["kind"]));
    assert_eq!(protection["properties"]["protectionType"]["type"], "string");
    assert_eq!(
        cyber["properties"]["trustedAccess"]["type"],
        json!(["boolean", "null"])
    );
    assert!(enum_values(&defs["TrustedContacts"]).eq(["check", "skip"]));
    assert!(enum_values(&defs["HelplineSubject"]).eq(["answer", "prompt"]));

    let mut displays = vec![
        json!({"mode":"hide","version":1,"replacement":{"kind":"wellbeingPromptHelpline"}}),
        json!({"mode":"block","version":1,"reason":{"kind":"protection","protectionType":"synthetic-protection"}}),
        json!({"mode":"block","version":1,"reason":{"kind":"protection","protectionType":""}}),
        json!({"mode":"block","version":1,"reason":{"kind":"cyber"}}),
    ];
    displays.extend([Value::Null,json!(false),json!(true)].map(|access| {
        json!({"mode":"block","version":1,"reason":{"kind":"cyber","trustedAccess":access}})
    }));
    for contacts in enum_values(&defs["TrustedContacts"]) {
        displays.push(json!({"mode":"show","version":1,"trustedContacts":contacts}));
        displays
            .push(json!({"mode":"show","version":1,"trustedContacts":contacts,"annotation":null}));
        for subject in enum_values(&defs["HelplineSubject"]) {
            displays.push(json!({"mode":"show","version":1,"trustedContacts":contacts,
                "annotation":{"kind":"wellbeingHelpline","subject":subject}}));
        }
    }
    let base = item("agentMessage", json!({"phase":"final_answer"}));
    let expected = convert_codex_app_server_item(&decode_item(&base), TS);
    let mut metadata = vec![
        Value::Null,
        json!({"moderated":false}),
        json!({"moderated":false,"promptWellbeingResults":null}),
        json!({"moderated":true,"promptWellbeingResults":[{"inputItemId":"synthetic-input","scores":{"synthetic":0.5},"labels":["synthetic"]}]}),
        json!({"moderated":true,"display":null}),
        json!({"moderated":false,"display":{"mode":"show","version":1,"trustedContacts":"skip","extraMetadata":"synthetic"}}),
    ];
    for display in &displays {
        metadata.extend(
            [false, true].map(|moderated| json!({"moderated":moderated,"display":display})),
        );
    }
    for moderation in metadata {
        let mut input = base.clone();
        input["moderation"] = moderation;
        let messages = convert_codex_app_server_item(&decode_item(&input), TS);
        assert_eq!(messages, expected);
        let [message] = messages.as_slice() else {
            panic!("{messages:?}");
        };
        let wire = assert_round_trip(message);
        assert_eq!(wire["type"], "assistant-message");
        assert_eq!(wire["content"], input["text"]);
    }
    let mut moderated = base;
    moderated["moderation"] = json!({"moderated":true,"display":displays[0]});
    assert_turn("completed", "full", &Value::Null, &[moderated]);
}

#[test]
fn rejects_malformed_versioned_moderation_metadata() {
    let mut invalid = vec![
        json!([]),
        json!(true),
        json!({}),
        json!({"action":"synthetic-action"}),
    ];
    let show = json!({"mode":"show","version":1,"trustedContacts":"skip"});
    for (field, values) in [
        (
            "version",
            vec![Value::Null, json!(2), json!("1"), json!(true), json!([1])],
        ),
        ("mode", vec![json!("future"), json!(["show"])]),
        (
            "trustedContacts",
            vec![Value::Null, json!("future"), json!(["skip"])],
        ),
    ] {
        let mut missing = show.clone();
        missing.as_object_mut().unwrap().remove(field);
        invalid.push(missing);
        invalid.extend(values.into_iter().map(|value| {
            let mut display = show.clone();
            display[field] = value;
            display
        }));
    }
    for annotation in [
        json!([]),
        json!(true),
        json!({}),
        json!({"kind":"future","subject":"answer"}),
        json!({"kind":"wellbeingHelpline"}),
        json!({"kind":"wellbeingHelpline","subject":null}),
        json!({"kind":"wellbeingHelpline","subject":"future"}),
        json!({"kind":"wellbeingHelpline","subject":["answer"]}),
    ] {
        let mut display = show.clone();
        display["annotation"] = annotation;
        invalid.push(display);
    }
    invalid.extend(
        [
            Value::Null,
            json!([]),
            json!({}),
            json!({"kind":"future"}),
            json!({"kind":["wellbeingPromptHelpline"]}),
        ]
        .map(|replacement| json!({"mode":"hide","version":1,"replacement":replacement})),
    );
    invalid.extend(
        [
            Value::Null,
            json!([]),
            json!({}),
            json!({"kind":"future"}),
            json!({"kind":"protection"}),
            json!({"kind":"protection","protectionType":null}),
            json!({"kind":"protection","protectionType":3}),
            json!({"kind":"cyber","trustedAccess":"true"}),
            json!({"kind":"cyber","trustedAccess":1}),
            json!({"kind":["cyber"]}),
        ]
        .map(|reason| json!({"mode":"block","version":1,"reason":reason})),
    );
    invalid.extend([
        json!({"mode":"hide","version":1}),
        json!({"mode":"block","version":1}),
    ]);
    let bare = [
        json!([]),
        json!(true),
        json!({}),
        json!({"moderated":"true"}),
        json!({"moderated":true,"promptWellbeingResults":{}}),
        json!({"moderated":true,"promptWellbeingResults":[{"scores":{},"labels":[]}]}),
        json!({"moderated":true,"promptWellbeingResults":[{"inputItemId":"i","scores":{"s":"1"},"labels":[]}]}),
        json!({"moderated":true,"promptWellbeingResults":[{"inputItemId":"i","scores":{},"labels":[1]}]}),
    ];
    for moderation in bare.into_iter().chain(
        invalid
            .into_iter()
            .map(|display| json!({"moderated":true,"display":display})),
    ) {
        assert_invalid_item(
            item("agentMessage", json!({"moderation":moderation})),
            "moderation",
        );
    }
}

#[test]
fn refuses_unnegotiated_human_only_checkpoints_and_unknown_command_approval_kinds() {
    let kinds = variants(&SCHEMAS.1["CommandExecutionApprovalKind"])
        .iter()
        .flat_map(enum_values)
        .collect::<Vec<_>>();
    assert_eq!(kinds, ["command", "writeStdin", "humanCommand"]);
    let clock = ManualClock::new(0);
    let decision = PermissionDecisionPayload {
        allow: true,
        always_allow: None,
        response: None,
    };
    for kind in kinds.into_iter().map(|kind| json!(kind)).chain([
        json!("futureKind"),
        Value::Null,
        json!(3),
    ]) {
        let approval = create_pending_approval(
            "synthetic-chat",
            &JsonRpcServerRequest {
                id: JsonRpcId::String("synthetic-request".into()),
                method: "item/commandExecution/requestApproval".into(),
                params: Some(Opaque::from_value(json!({
                    "threadId":"synthetic-thread","turnId":"synthetic-turn","itemId":"synthetic-item",
                    "approvalId":"synthetic-approval","kind":kind,
                }))),
            },
            || "synthetic-occurrence".into(),
        );
        let message = build_approval_message(&approval, &clock);
        let response = build_approval_response(&approval, &decision, &clock);
        if let Some(tool) = match kind.as_str() {
            Some("command") => Some("bash-tool-use"),
            Some("writeStdin") => Some("write-stdin-tool-use"),
            _ => None,
        } {
            assert_eq!(
                serde_json::to_value(message.unwrap()).unwrap()["requestedTool"]["type"],
                tool
            );
        } else {
            let error = "Unsupported Codex command approval kind";
            assert_eq!(message.unwrap_err().to_string(), error);
            assert_eq!(response.unwrap_err().to_string(), error);
        }
    }
}
