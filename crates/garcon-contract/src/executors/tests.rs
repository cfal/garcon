use super::*;
use serde::de::DeserializeOwned;
use serde_json::json;

const REMOTE_ID: &str = "22222222-2222-4222-8222-222222222222";
const BASE64URL_ALPHABET: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64url(bytes: &[u8]) -> String {
    let alphabet = BASE64URL_ALPHABET.as_bytes();
    let mut text = String::new();
    for group in bytes.chunks(3) {
        let first = u32::from(group[0]);
        let second = u32::from(*group.get(1).unwrap_or(&0));
        let third = u32::from(*group.get(2).unwrap_or(&0));
        text.push(alphabet[(first >> 2) as usize] as char);
        text.push(alphabet[((first & 3) << 4 | second >> 4) as usize] as char);
        if group.len() > 1 {
            text.push(alphabet[((second & 15) << 2 | third >> 6) as usize] as char);
        }
        if group.len() > 2 {
            text.push(alphabet[(third & 63) as usize] as char);
        }
    }
    text
}

fn remote() -> serde_json::Value {
    json!({
        "id": REMOTE_ID, "label": "Worker", "enabled": true, "kind": "remote", "direction": "executor-connects",
        "availability": "offline", "instanceId": null, "projectBasePath": null, "lastError": null,
        "bulk": { "availability": "offline", "lastError": null },
        "executorServices": { "files": false, "git": false, "gh": false, "terminals": false, "directoryCreation": false, "browser": false },
        "allowControllerCli": false, "allowExecutorManagement": false,
    })
}

#[test]
fn executor_secrets_match_canonical_32_byte_base64url_encoding_in_browser_and_worker() {
    for suffix in BASE64URL_ALPHABET.chars() {
        let secret = format!("{}{suffix}", "A".repeat(42));
        let canonical = BASE64URL_ALPHABET.find(suffix).unwrap() % 4 == 0;
        assert_eq!(is_executor_secret(&json!(secret)), canonical, "{secret}");
    }
    for byte in 0..=255_u8 {
        let secret = base64url(&[byte; 32]);
        assert!(is_executor_secret(&json!(secret)), "{secret}");
    }
    for value in [
        Value::Null,
        json!(3),
        json!(""),
        json!("A".repeat(42)),
        json!("A".repeat(44)),
        json!("+".repeat(43)),
        json!("/".repeat(43)),
        json!(format!("{}=", "A".repeat(43))),
    ] {
        assert!(!is_executor_secret(&value));
    }
    assert!(!is_executor_secret(&json!(undefined_marker())));
}

fn undefined_marker() -> serde_json::Value {
    json!({ "$": "undefined" })
}

#[test]
fn only_absent_or_null_executor_identity_defaults_to_local() {
    for value in [Value::Null, json!(LOCAL_EXECUTOR_ID)] {
        assert_eq!(parse_executor_id(&value).as_deref(), Some("local"));
    }
    assert_eq!(effective_executor_id(Some(REMOTE_ID)), REMOTE_ID);
    assert_eq!(
        parse_executor_id(&json!(REMOTE_ID)).as_deref(),
        Some(REMOTE_ID)
    );
    assert_eq!(effective_executor_id(None), "local");
    assert_eq!(effective_executor_id(Some("")), "");
    for value in [
        json!(""),
        json!("unknown"),
        json!("LOCAL"),
        json!(3),
        json!({}),
        json!([]),
    ] {
        assert_eq!(parse_executor_id(&value), None, "{value}");
    }
    assert!(is_remote_executor_id(&json!(
        "22222222-2222-4222-8222-22222222222a"
    )));
    assert!(!is_remote_executor_id(&json!(
        "22222222-2222-4222-8222-22222222222A"
    )));
    assert!(!is_remote_executor_id(&json!(
        "22222222-2222-5222-8222-222222222222"
    )));
    assert!(!is_remote_executor_id(&json!(
        "22222222-2222-4222-c222-222222222222"
    )));
}

#[test]
fn executor_mutation_contracts_reject_incomplete_and_extraneous_fields() {
    assert_eq!(
        parse_create_executor_request(
            &json!({ "label": " Worker ", "direction": "executor-connects" })
        ),
        Some(CreateExecutorRequest {
            label: "Worker".to_owned(),
            allow_executor_management: None,
            allow_controller_cli: None,
            no_tls: None,
            allow_unverified_tls: None,
            target: ExecutorConnectionTarget::ExecutorConnects {
                advertised_url: None
            },
        })
    );
    assert_eq!(
        parse_create_executor_request(
            &json!({ "label": "Worker", "direction": "controller-connects" })
        ),
        None
    );
    assert_eq!(
        parse_create_executor_request(
            &json!({ "label": "Worker", "direction": "executor-connects", "secret": "hidden" })
        ),
        None
    );
    assert_eq!(parse_update_executor_request(&json!({})), None);
    assert_eq!(
        parse_update_executor_request(&json!({ "enabled": false })),
        Some(UpdateExecutorRequest {
            allow_executor_management: None,
            label: None,
            enabled: Some(false),
            allow_controller_cli: None,
            connection: None,
        })
    );
    assert_eq!(
        parse_update_executor_request(&json!({ "label": " " })),
        None
    );
    assert_eq!(
        parse_update_executor_request(
            &json!({ "connection": { "direction": "executor-connects", "connectionUrl": "url" } })
        ),
        None
    );
    assert_eq!(parse_update_executor_request(&Value::Null), None);
}

#[test]
fn certificate_verification_opt_out_is_explicit_and_only_applies_to_the_dialing_controller() {
    let request = json!({
        "label": "Worker",
        "direction": "controller-connects",
        "connectionUrl": "wss://worker.test/executor#secret=synthetic",
    });
    let mut opted_out = request.clone();
    opted_out["allowUnverifiedTls"] = json!(true);
    assert_eq!(
        parse_create_executor_request(&opted_out).and_then(|request| request.allow_unverified_tls),
        Some(true)
    );
    let mut as_text = request.clone();
    as_text["allowUnverifiedTls"] = json!("true");
    assert_eq!(parse_create_executor_request(&as_text), None);
    assert_eq!(
        parse_create_executor_request(
            &json!({ "label": "Worker", "direction": "executor-connects", "allowUnverifiedTls": true })
        ),
        None
    );
    let connection = json!({
        "direction": "controller-connects",
        "connectionUrl": "wss://worker.test/executor#secret=synthetic",
        "noTls": false,
        "allowUnverifiedTls": true,
    });
    let expected = UpdateExecutorRequest {
        allow_executor_management: None,
        label: None,
        enabled: None,
        allow_controller_cli: None,
        connection: Some(ExecutorConnectionUpdate {
            direction: ExecutorDirection::ControllerConnects,
            connection_url: Some("wss://worker.test/executor#secret=synthetic".to_owned()),
            no_tls: false,
            allow_unverified_tls: Some(true),
        }),
    };
    assert_eq!(
        parse_update_executor_request(&json!({ "connection": connection })),
        Some(expected.clone())
    );
    let mut listening = connection.clone();
    listening["direction"] = json!("executor-connects");
    assert_eq!(
        parse_update_executor_request(&json!({ "connection": listening })),
        None
    );
    let mut as_number = connection.clone();
    as_number["allowUnverifiedTls"] = json!(1);
    assert_eq!(
        parse_update_executor_request(&json!({ "connection": as_number })),
        None
    );
}

#[test]
fn management_grants_are_explicit_booleans_independent_of_workspace_cli_access() {
    let request = json!({ "label": "Worker", "direction": "executor-connects" });
    for granted in [true, false] {
        let mut with_grant = request.clone();
        with_grant["allowExecutorManagement"] = json!(granted);
        assert_eq!(
            parse_create_executor_request(&with_grant)
                .and_then(|request| request.allow_executor_management),
            Some(granted)
        );
        assert_eq!(
            parse_update_executor_request(&json!({ "allowExecutorManagement": granted })),
            Some(UpdateExecutorRequest {
                allow_executor_management: Some(granted),
                label: None,
                enabled: None,
                allow_controller_cli: None,
                connection: None,
            })
        );
    }
    for granted in [Value::Null, json!("true"), json!(1), json!({})] {
        let mut with_grant = request.clone();
        with_grant["allowExecutorManagement"] = granted.clone();
        assert_eq!(
            parse_create_executor_request(&with_grant),
            None,
            "{granted}"
        );
        assert_eq!(
            parse_update_executor_request(&json!({ "allowExecutorManagement": granted })),
            None
        );
    }
}

#[test]
fn connection_updates_permit_an_omitted_url_but_reject_empty_or_malformed_url_fields() {
    for direction in ["executor-connects", "controller-connects"] {
        let connection = json!({ "direction": direction, "noTls": true });
        assert_eq!(
            parse_update_executor_request(&json!({ "connection": connection.clone() })),
            Some(UpdateExecutorRequest {
                allow_executor_management: None,
                label: None,
                enabled: None,
                allow_controller_cli: None,
                connection: Some(ExecutorConnectionUpdate {
                    direction: if direction == "executor-connects" {
                        ExecutorDirection::ExecutorConnects
                    } else {
                        ExecutorDirection::ControllerConnects
                    },
                    connection_url: None,
                    no_tls: true,
                    allow_unverified_tls: None,
                }),
            })
        );
        for connection_url in [json!(""), Value::Null, json!(3)] {
            let mut with_url = connection.clone();
            with_url["connectionUrl"] = connection_url;
            assert_eq!(
                parse_update_executor_request(&json!({ "connection": with_url })),
                None
            );
        }
    }
}

#[test]
fn public_snapshots_exclude_credentials_and_preserve_unavailable_remote_targets() {
    let remote = remote();
    assert_eq!(
        parse_executors(&json!([remote.clone()])),
        Some(vec![parse_executor_snapshot(&remote).unwrap()])
    );
    assert_eq!(
        serde_json::to_value(parse_executor_snapshot(&remote).unwrap()).unwrap(),
        remote
    );
    let ready = json!({
        "id": REMOTE_ID, "label": "Worker", "enabled": true, "kind": "remote", "direction": "executor-connects",
        "availability": "ready", "instanceId": "synthetic-instance", "projectBasePath": "/", "lastError": null,
        "bulk": { "availability": "offline", "lastError": null },
        "executorServices": { "files": false, "git": false, "gh": false, "terminals": false, "directoryCreation": false, "browser": false },
        "allowControllerCli": false, "allowExecutorManagement": false,
    });
    let mut reconnecting = ready.clone();
    reconnecting["availability"] = json!("reconnecting");
    assert_eq!(
        parse_executors(&json!([reconnecting.clone()])),
        Some(vec![parse_executor_snapshot(&reconnecting).unwrap()])
    );
    let mut resuming = ready.clone();
    resuming["availability"] = json!("resuming");
    assert_eq!(parse_executors(&json!([resuming])), None);
    for instance_id in [
        undefined_marker(),
        json!(""),
        json!(3),
        json!({}),
        json!("x".repeat(129)),
    ] {
        let mut snapshot = remote.clone();
        if instance_id == undefined_marker() {
            snapshot.as_object_mut().unwrap().shift_remove("instanceId");
        } else {
            snapshot["instanceId"] = instance_id.clone();
        }
        assert_eq!(parse_executors(&json!([snapshot])), None, "{instance_id}");
    }
    let mut without_directory_creation = remote.clone();
    without_directory_creation["executorServices"]
        .as_object_mut()
        .unwrap()
        .shift_remove("directoryCreation");
    let mut directory_creation_as_text = remote.clone();
    directory_creation_as_text["executorServices"]["directoryCreation"] = json!("yes");
    for executor_services in [
        without_directory_creation["executorServices"].clone(),
        directory_creation_as_text["executorServices"].clone(),
    ] {
        let mut snapshot = remote.clone();
        snapshot["executorServices"] = executor_services;
        assert_eq!(parse_executors(&json!([snapshot])), None);
    }
    for extra in [
        json!({ "secret": "hidden" }),
        json!({ "connectionUrl": "hidden" }),
    ] {
        let mut snapshot = remote.clone();
        snapshot
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert_eq!(parse_executors(&json!([snapshot])), None);
    }
    assert_eq!(
        parse_executors(&json!([remote.clone(), remote.clone()])),
        None
    );
    let mut local_id = ready.clone();
    local_id["id"] = json!("local");
    assert_eq!(parse_executors(&json!([local_id])), None);
    for availability in ["connecting", "ready", "reconnecting", "offline"] {
        let mut partial = ready.clone();
        partial["bulk"] = json!({
            "availability": availability,
            "lastError": { "code": "EXECUTOR_BULK_UNAVAILABLE", "message": "Synthetic failure" },
        });
        assert_eq!(
            serde_json::to_value(parse_executors(&json!([partial.clone()])).unwrap()).unwrap(),
            json!([partial])
        );
    }
    for bulk in [
        Value::Null,
        undefined_marker(),
        json!({}),
        json!({ "availability": "waiting", "lastError": null }),
        json!({ "availability": "ready", "lastError": { "code": 1, "message": "Invalid" } }),
        json!({ "availability": "ready", "lastError": null, "secret": "hidden" }),
    ] {
        let mut snapshot = remote.clone();
        if bulk == undefined_marker() {
            snapshot.as_object_mut().unwrap().shift_remove("bulk");
        } else {
            snapshot["bulk"] = bulk.clone();
        }
        assert_eq!(parse_executors(&json!([snapshot])), None, "{bulk}");
    }
    let mut local = ready.clone();
    local["id"] = json!("local");
    local["kind"] = json!("local");
    local["direction"] = Value::Null;
    local["bulk"] = Value::Null;
    assert_eq!(
        serde_json::to_value(parse_executors(&json!([local.clone()])).unwrap()).unwrap(),
        json!([local])
    );
    let mut local_with_bulk = local.clone();
    local_with_bulk["bulk"] = ready["bulk"].clone();
    assert_eq!(parse_executors(&json!([local_with_bulk])), None);
    assert_eq!(parse_executors(&json!(remote)), None);
    assert_eq!(parse_executor_snapshot(&json!([])), None);
    assert_eq!(
        parse_executor_connection(
            &json!({ "connectionUrl": "wss://worker.test", "noTls": true, "allowUnverifiedTls": false })
        ),
        Some(ExecutorConnection {
            connection_url: "wss://worker.test".to_owned(),
            no_tls: true,
            allow_unverified_tls: false,
        })
    );
    assert_eq!(
        parse_executor_connection(&json!({ "connectionUrl": "wss://worker.test", "noTls": true })),
        None
    );
}

const URL: &str = "wss://worker.test/executor#secret=synthetic";

fn read<T: DeserializeOwned>(value: &Value) -> Result<T, serde_json::Error> {
    serde_json::from_value(value.clone())
}

fn refusal<B: DeserializeOwned, T: TryFrom<B, Error = InvalidExecutorRequest>>(
    value: &Value,
) -> &'static str {
    let body: B = read(value).unwrap();
    T::try_from(body).err().unwrap().0
}

fn field_refusal<B: DeserializeOwned>(value: &Value) -> String {
    match read::<B>(value) {
        Ok(_) => panic!("{value} was read"),
        Err(error) => error.to_string(),
    }
}

fn with(base: &Value, fields: Value) -> Value {
    let mut merged = base.clone();
    merged
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    merged
}

fn without(base: &Value, key: &str) -> Value {
    let mut trimmed = base.clone();
    trimmed.as_object_mut().unwrap().shift_remove(key);
    trimmed
}

fn listening() -> Value {
    json!({ "label": "Worker", "direction": "executor-connects" })
}

fn dialing() -> Value {
    json!({ "label": "Worker", "direction": "controller-connects", "connectionUrl": URL })
}

fn connection(direction: &str) -> Value {
    json!({ "direction": direction, "noTls": false })
}

#[test]
fn typed_executor_requests_refuse_each_cross_field_rule_in_the_old_parsers_order() {
    let create = refusal::<CreateExecutorBody, CreateExecutorRequest>;
    for (base, fields, rule) in [
        (
            listening(),
            json!({ "allowUnverifiedTls": true }),
            UNVERIFIED_TLS_WITHOUT_DIALING_CONTROLLER,
        ),
        (
            listening(),
            json!({ "connectionUrl": URL }),
            CONNECTION_URL_WITHOUT_DIALING_CONTROLLER,
        ),
        (
            listening(),
            json!({ "allowUnverifiedTls": true, "connectionUrl": URL }),
            UNVERIFIED_TLS_WITHOUT_DIALING_CONTROLLER,
        ),
        (
            dialing(),
            json!({ "advertisedUrl": URL }),
            ADVERTISED_URL_WITHOUT_LISTENING_CONTROLLER,
        ),
        (
            without(&dialing(), "connectionUrl"),
            json!({}),
            DIALING_CONTROLLER_WITHOUT_CONNECTION_URL,
        ),
        (
            without(&dialing(), "connectionUrl"),
            json!({ "advertisedUrl": URL }),
            DIALING_CONTROLLER_WITHOUT_CONNECTION_URL,
        ),
    ] {
        assert_eq!(create(&with(&base, fields.clone())), rule, "{fields}");
    }
    assert_eq!(
        refusal::<UpdateExecutorBody, UpdateExecutorRequest>(&json!({})),
        EMPTY_UPDATE
    );
    assert_eq!(
        refusal::<ExecutorConnectionUpdateBody, ExecutorConnectionUpdate>(&with(
            &connection("executor-connects"),
            json!({ "allowUnverifiedTls": true })
        )),
        UNVERIFIED_TLS_WITHOUT_DIALING_CONTROLLER
    );
}

#[test]
fn typed_executor_requests_accept_what_each_cross_field_rule_allows() {
    let listening_request =
        |fields: Value| read::<CreateExecutorRequest>(&with(&listening(), fields)).unwrap();
    assert_eq!(
        listening_request(json!({ "allowUnverifiedTls": false })).allow_unverified_tls,
        Some(false)
    );
    assert_eq!(
        listening_request(json!({ "advertisedUrl": URL })).target,
        ExecutorConnectionTarget::ExecutorConnects {
            advertised_url: Some(URL.to_owned())
        }
    );
    let dialing_request =
        read::<CreateExecutorRequest>(&with(&dialing(), json!({ "allowUnverifiedTls": true })))
            .unwrap();
    assert_eq!(dialing_request.allow_unverified_tls, Some(true));
    assert_eq!(
        dialing_request.target,
        ExecutorConnectionTarget::ControllerConnects {
            connection_url: URL.to_owned()
        }
    );
    for (direction, allow_unverified_tls) in [
        (ExecutorDirection::ExecutorConnects, false),
        (ExecutorDirection::ControllerConnects, false),
        (ExecutorDirection::ControllerConnects, true),
    ] {
        let body = json!({
            "connection": {
                "direction": direction, "noTls": true, "allowUnverifiedTls": allow_unverified_tls,
            },
        });
        assert_eq!(
            read::<UpdateExecutorRequest>(&body).unwrap().connection,
            Some(ExecutorConnectionUpdate {
                direction,
                connection_url: None,
                no_tls: true,
                allow_unverified_tls: Some(allow_unverified_tls),
            })
        );
    }
    for field in [
        json!({ "label": "Worker" }),
        json!({ "enabled": false }),
        json!({ "allowControllerCli": false }),
        json!({ "allowExecutorManagement": false }),
        json!({ "connection": connection("controller-connects") }),
    ] {
        let request = read::<UpdateExecutorRequest>(&field).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), field);
    }
}

#[test]
fn typed_executor_labels_are_measured_untrimmed_and_returned_trimmed() {
    for label in [
        String::new(),
        "  ".to_owned(),
        "\u{feff}".to_owned(),
        "L".repeat(101),
        format!(" {} ", "L".repeat(99)),
        "\u{10000}".repeat(51),
    ] {
        let body = with(&listening(), json!({ "label": label }));
        assert_eq!(field_refusal::<CreateExecutorBody>(&body), INVALID_LABEL);
        assert_eq!(
            field_refusal::<UpdateExecutorBody>(&json!({ "label": label })),
            INVALID_LABEL
        );
    }
    for (label, trimmed) in [
        (" Worker ".to_owned(), "Worker".to_owned()),
        ("L".repeat(100), "L".repeat(100)),
        (format!("{} ", "L".repeat(99)), "L".repeat(99)),
        ("\u{10000}".repeat(50), "\u{10000}".repeat(50)),
    ] {
        let body = with(&listening(), json!({ "label": label }));
        assert_eq!(read::<CreateExecutorRequest>(&body).unwrap().label, trimmed);
        assert_eq!(
            read::<UpdateExecutorRequest>(&json!({ "label": label }))
                .unwrap()
                .label,
            Some(trimmed)
        );
    }
}

#[test]
fn typed_executor_connection_urls_are_non_empty_and_bounded_in_utf16_units() {
    let fits = "u".repeat(4096);
    let wide = "\u{10000}".repeat(2048);
    for url in [fits.clone(), wide.clone()] {
        for body in [
            with(&listening(), json!({ "advertisedUrl": url })),
            with(&dialing(), json!({ "connectionUrl": url })),
        ] {
            read::<CreateExecutorRequest>(&body).unwrap();
        }
        read::<ExecutorConnectionUpdate>(&with(
            &connection("controller-connects"),
            json!({ "connectionUrl": url }),
        ))
        .unwrap();
    }
    for url in [String::new(), "u".repeat(4097), format!("{wide}u")] {
        for body in [
            with(&listening(), json!({ "advertisedUrl": url })),
            with(&dialing(), json!({ "connectionUrl": url })),
        ] {
            assert_eq!(
                field_refusal::<CreateExecutorBody>(&body),
                INVALID_CONNECTION_URL
            );
        }
        assert_eq!(
            field_refusal::<ExecutorConnectionUpdateBody>(&with(
                &connection("controller-connects"),
                json!({ "connectionUrl": url }),
            )),
            INVALID_CONNECTION_URL
        );
    }
}

#[test]
fn typed_executor_request_fields_refuse_null_mistyped_and_unknown_values() {
    let not_booleans = [Value::Null, json!("true"), json!(1), json!({}), json!([])];
    let not_strings = [Value::Null, json!(true), json!(1), json!({}), json!([])];
    let create_fields = [
        ("allowExecutorManagement", &not_booleans),
        ("allowControllerCli", &not_booleans),
        ("noTls", &not_booleans),
        ("allowUnverifiedTls", &not_booleans),
        ("advertisedUrl", &not_strings),
        ("label", &not_strings),
        ("direction", &not_strings),
    ];
    for (key, values) in create_fields {
        for value in values {
            let body = with(&listening(), json!({ key: value }));
            assert!(read::<CreateExecutorBody>(&body).is_err(), "{body}");
        }
    }
    for value in &not_strings {
        let body = with(&dialing(), json!({ "connectionUrl": value }));
        assert!(read::<CreateExecutorBody>(&body).is_err(), "{body}");
    }
    let update_fields = [
        ("allowExecutorManagement", &not_booleans),
        ("allowControllerCli", &not_booleans),
        ("enabled", &not_booleans),
        ("label", &not_strings),
        ("connection", &not_booleans),
    ];
    for (key, values) in update_fields {
        for value in values {
            let body = json!({ key: value });
            assert!(read::<UpdateExecutorBody>(&body).is_err(), "{body}");
        }
    }
    let connection_fields = [
        ("direction", &not_strings),
        ("noTls", &not_booleans),
        ("allowUnverifiedTls", &not_booleans),
        ("connectionUrl", &not_strings),
    ];
    for (key, values) in connection_fields {
        for value in values {
            let body = with(&connection("controller-connects"), json!({ key: value }));
            assert!(
                read::<ExecutorConnectionUpdateBody>(&body).is_err(),
                "{body}"
            );
        }
    }
    for missing in ["label", "direction"] {
        assert!(read::<CreateExecutorBody>(&without(&listening(), missing)).is_err());
    }
    for missing in ["direction", "noTls"] {
        let body = without(&connection("controller-connects"), missing);
        assert!(
            read::<ExecutorConnectionUpdateBody>(&body).is_err(),
            "{body}"
        );
    }
    for direction in ["", "unknown", "Executor-Connects"] {
        let body = with(&listening(), json!({ "direction": direction }));
        assert!(read::<CreateExecutorBody>(&body).is_err(), "{body}");
    }
    for extra in [json!({ "secret": "hidden" }), json!({ "enabled": true })] {
        assert!(read::<CreateExecutorBody>(&with(&listening(), extra.clone())).is_err());
        assert!(read::<CreateExecutorBody>(&with(&dialing(), extra)).is_err());
    }
    for extra in [
        json!({ "secret": "hidden" }),
        json!({ "direction": "executor-connects" }),
    ] {
        assert!(read::<UpdateExecutorBody>(&with(&json!({ "enabled": true }), extra)).is_err());
    }
    for extra in [json!({ "secret": "hidden" }), json!({ "label": "Worker" })] {
        let body = with(&connection("controller-connects"), extra);
        assert!(
            read::<ExecutorConnectionUpdateBody>(&body).is_err(),
            "{body}"
        );
    }
}

#[test]
fn typed_executor_requests_serialize_to_bodies_the_stored_configuration_parsers_accept() {
    let create = with(
        &dialing(),
        json!({
            "label": " Worker ", "noTls": true, "allowUnverifiedTls": true,
            "allowControllerCli": true, "allowExecutorManagement": false,
        }),
    );
    let request = read::<CreateExecutorRequest>(&create).unwrap();
    assert_eq!(
        parse_create_executor_request(&serde_json::to_value(&request).unwrap()),
        Some(request)
    );
    let update = json!({
        "label": " Worker ", "enabled": false, "allowControllerCli": true, "allowExecutorManagement": true,
        "connection": { "direction": "controller-connects", "connectionUrl": URL, "noTls": true, "allowUnverifiedTls": false },
    });
    let request = read::<UpdateExecutorRequest>(&update).unwrap();
    assert_eq!(
        parse_update_executor_request(&serde_json::to_value(&request).unwrap()),
        Some(request)
    );
}
