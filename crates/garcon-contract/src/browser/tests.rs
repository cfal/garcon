use super::*;
use serde_json::json;

#[test]
fn primary_control_and_browser_preview_credit_are_disjoint() {
    use crate::ws_protocol::{parse_primary_ws_client_message, parse_primary_ws_server_message};
    for data in [
        json!({"type":"browser-preview-ticket-request","requestId":"r"}),
        json!({"type":"browser-watch","watchId":"w","executorId":"local","runtimeId":"r","tabId":"t"}),
        json!({"type":"browser-unwatch","watchId":"w","executorId":"local","tabId":"t"}),
        json!({"type":"browser-resize","resizeId":"i","executorId":"local","runtimeId":"r","tabId":"t","viewport":{"width":800,"height":600,"deviceScaleFactor":1.0}}),
    ] {
        assert_eq!(
            serde_json::to_value(
                parse_primary_ws_client_message(&data).expect("valid wire fixture")
            )
            .expect("valid wire fixture"),
            data
        );
        assert!(BrowserPreviewClientMessage::deserialize(&data).is_err());
    }
    for data in [
        json!({"type":"browser-preview-ticket","requestId":"r","ticket":"test"}),
        json!({"type":"browser-preview-ticket-refused","requestId":"r","retryAfterMs":250}),
        json!({"type":"browser-preview-retired","requestId":"r"}),
        json!({"type":"browser-resize-result","executorId":"local","runtimeId":"r","tabId":"t","resizeId":"i","ok":true,"code":null,"message":null,"retryable":false}),
    ] {
        assert_eq!(
            serde_json::to_value(
                parse_primary_ws_server_message(&data).expect("valid wire fixture")
            )
            .expect("valid wire fixture"),
            data
        );
        assert!(BrowserPreviewHeader::deserialize(&data).is_err());
    }
    let mut ack = json!({"type":"browser-frame-ack","executorId":"local","runtimeId":"r","tabId":"t","watchId":"w","seq":1});
    assert!(
        parse_primary_ws_client_message(&ack)
            .expect("valid wire fixture")
            .is_none()
    );
    assert_eq!(
        serde_json::to_value(
            BrowserPreviewClientMessage::deserialize(&ack).expect("valid wire fixture")
        )
        .expect("valid wire fixture"),
        ack
    );
    ack["seq"] = json!(1_u64 << 53);
    assert!(BrowserPreviewClientMessage::deserialize(&ack).is_err());
    let mut frame = json!({"type":"browser-frame","executorId":"local","runtimeId":"\u{0001}".repeat(128),"tabId":"\u{0001}".repeat(128),"watchId":"\u{0001}".repeat(128),"seq":9_007_199_254_740_991_u64,"width":3840,"height":2400,"viewportWidth":3840.0,"viewportHeight":2400.0});
    assert!(
        parse_primary_ws_server_message(&frame)
            .expect("valid wire fixture")
            .is_none()
    );
    let parsed = BrowserPreviewHeader::deserialize(&frame).expect("valid wire fixture");
    assert!(
        serde_json::to_vec(&parsed)
            .expect("valid wire fixture")
            .len()
            + 10
            < 2 * 1024 * 1024
    );
    assert_eq!(
        serde_json::to_value(parsed).expect("valid wire fixture"),
        frame
    );
    frame["watchId"] = json!("é".repeat(65));
    assert!(BrowserPreviewHeader::deserialize(&frame).is_err());
}

#[test]
fn rejects_invalid_browser_envelopes() {
    use crate::ws_protocol::{parse_primary_ws_client_message, parse_primary_ws_server_message};
    for bad in ["", "a===", "AAA!", "AA=A", "AAB=", "éAA"] {
        assert!(!is_valid_frame_base64(bad));
    }
    for good in ["AA==", "AAE=", "A+/B"] {
        assert!(is_valid_frame_base64(good));
    }
    assert!(!is_valid_frame_base64(
        &"A".repeat(BROWSER_MAX_FRAME_BASE64_BYTES + 4)
    ));
    for data in [
        json!({"type":"browser-preview-ticket-request","requestId":"é".repeat(65)}),
        json!({"type":"browser-watch","executorId":"local","tabId":"t"}),
        json!({"type":"browser-preview-ticket-request","requestId":"r","extra":true}),
    ] {
        assert!(
            parse_primary_ws_client_message(&data)
                .expect("object")
                .is_none()
        );
    }
    let invalid = json!({"type":"browser-resize-result","executorId":"local","runtimeId":"r","tabId":"t","resizeId":"i","ok":true,"code":null,"message":null,"retryable":true});
    assert!(
        parse_primary_ws_server_message(&invalid)
            .expect("object")
            .is_none()
    );
    let tab = json!({"tabId":"t","holder":"none","dialogId":"d"});
    let projected = BrowserAgentTab::deserialize(&tab).expect("projection");
    assert_eq!(serde_json::to_value(projected).expect("projection"), tab);
    assert!(
        BrowserAgentTab::deserialize(
            &json!({"tabId":"t","holder":"none","dialogId":null,"title":"unexpected"})
        )
        .is_err()
    );
}

fn url(text: &str) -> Url {
    Url::parse(text).expect("test URL parses")
}

fn rule(pattern: &str, access: Option<BrowserPermission>) -> BrowserSiteRule {
    BrowserSiteRule {
        pattern: pattern.to_owned(),
        access,
        downloads: None,
        uploads: None,
    }
}

#[test]
fn address_bar_input_becomes_a_browsable_url() {
    let cases = [
        ("localhost:3000", "http://localhost:3000/"),
        ("127.0.0.1:8080/app", "http://127.0.0.1:8080/app"),
        ("[::1]:5173", "http://[::1]:5173/"),
        ("app.localhost", "http://app.localhost/"),
        ("example.com/docs", "https://example.com/docs"),
        ("  HTTPS://Example.com  ", "https://example.com/"),
        (
            "http://example.com:8000/x?y#z",
            "http://example.com:8000/x?y#z",
        ),
        ("ABOUT:BLANK", "about:blank"),
    ];
    for (input, expected) in cases {
        assert_eq!(
            normalize_browser_url(input).as_deref(),
            Ok(expected),
            "{input}"
        );
    }
}

#[test]
fn unsupported_schemes_are_refused() {
    for input in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "data:text/html,hi",
        "chrome://settings",
        "ftp://example.com",
        "mailto:someone@example.com",
        "",
        "   ",
    ] {
        assert!(normalize_browser_url(input).is_err(), "{input}");
    }
    assert!(normalize_browser_url(&"a".repeat(BROWSER_MAX_URL_BYTES + 1)).is_err());
}

#[test]
fn browsable_urls_are_http_https_or_blank() {
    assert!(is_browsable_url("about:blank"));
    assert!(is_browsable_url("https://example.com/"));
    assert!(!is_browsable_url("chrome-error://chromewebdata/"));
    assert!(!is_browsable_url("file:///tmp/x"));
}

#[test]
fn site_patterns_parse_hosts_wildcards_schemes_and_ports() {
    let pattern = BrowserSitePattern::parse("HTTPS://*.Example.com:8443").expect("parses");
    assert!(pattern.matches(&url("https://api.example.com:8443/x")));
    assert!(!pattern.matches(&url("https://example.com:8443/")));
    assert!(!pattern.matches(&url("http://api.example.com:8443/")));
    assert!(!pattern.matches(&url("https://api.example.com/")));

    let default_port = BrowserSitePattern::parse("example.com:443").expect("parses");
    assert!(default_port.matches(&url("https://example.com/")));
    assert!(!default_port.matches(&url("http://example.com/")));

    let loopback = BrowserSitePattern::parse("[::1]:3000").expect("parses");
    assert!(loopback.matches(&url("http://[::1]:3000/")));

    let ip = BrowserSitePattern::parse("127.0.0.1").expect("parses");
    assert!(ip.matches(&url("http://127.0.0.1:9999/")));

    assert!(
        !BrowserSitePattern::parse("example.com")
            .expect("parses")
            .matches(&url("https://notexample.com/"))
    );

    for invalid in [
        "",
        "ftp://example.com",
        "example.com/path",
        "*.*.example.com",
        "*.127.0.0.1",
        "example.com:",
        "example.com:99999",
        "user@example.com",
        "exa mple.com",
    ] {
        assert!(BrowserSitePattern::parse(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn the_most_specific_rule_sets_each_permission() {
    let policy = BrowserAgentPolicy {
        defaults: BrowserSitePermissions {
            access: BrowserPermission::Allow,
            downloads: BrowserPermission::Deny,
            uploads: BrowserPermission::Deny,
        },
        sites: vec![
            BrowserSiteRule {
                pattern: "*.example.com".to_owned(),
                access: Some(BrowserPermission::Deny),
                downloads: Some(BrowserPermission::Allow),
                uploads: None,
            },
            rule("docs.example.com", Some(BrowserPermission::Allow)),
            BrowserSiteRule {
                pattern: "https://docs.example.com".to_owned(),
                access: None,
                downloads: None,
                uploads: Some(BrowserPermission::Allow),
            },
        ],
    };
    policy.validate().expect("valid policy");

    let docs = policy.permissions_for(&url("https://docs.example.com/a"));
    assert_eq!(docs.access, BrowserPermission::Allow);
    assert_eq!(docs.downloads, BrowserPermission::Allow);
    assert_eq!(docs.uploads, BrowserPermission::Allow);

    let plain_docs = policy.permissions_for(&url("http://docs.example.com/a"));
    assert_eq!(plain_docs.uploads, BrowserPermission::Deny);

    let api = policy.permissions_for(&url("https://api.example.com/"));
    assert_eq!(api.access, BrowserPermission::Deny);
    assert!(!policy.allows(
        &url("https://api.example.com/"),
        BrowserSitePermissionKind::Access
    ));

    let elsewhere = policy.permissions_for(&url("https://example.org/"));
    assert_eq!(elsewhere, policy.defaults);
    assert_eq!(policy.permissions_for(&url("about:blank")), policy.defaults);
}

#[test]
fn policy_validation_rejects_duplicates_and_bad_patterns() {
    let duplicate = BrowserAgentPolicy {
        sites: vec![rule("Example.com", None), rule("example.com", None)],
        ..BrowserAgentPolicy::default()
    };
    assert!(duplicate.validate().is_err());

    let invalid = BrowserAgentPolicy {
        sites: vec![rule("example.com/path", None)],
        ..BrowserAgentPolicy::default()
    };
    assert!(invalid.validate().is_err());

    let too_many = BrowserAgentPolicy {
        sites: (0..=BROWSER_MAX_POLICY_SITES)
            .map(|index| rule(&format!("site{index}.example.com"), None))
            .collect(),
        ..BrowserAgentPolicy::default()
    };
    assert!(too_many.validate().is_err());
}

#[test]
fn the_default_policy_allows_access_and_downloads_but_not_uploads() {
    let defaults = BrowserAgentPolicy::default().defaults;
    assert_eq!(defaults.access, BrowserPermission::Allow);
    assert_eq!(defaults.downloads, BrowserPermission::Allow);
    assert_eq!(defaults.uploads, BrowserPermission::Deny);
}

#[test]
fn wire_shapes_are_stable() {
    let event = BrowserEvent::TabClosed {
        runtime_id: "r".to_owned(),
        tab_id: "t".to_owned(),
        reason: BrowserCloseReason::BrowserExited,
    };
    assert_eq!(
        serde_json::to_value(&event).expect("serializes"),
        json!({"event": "tab-closed", "runtimeId": "r", "tabId": "t", "reason": "browser-exited"})
    );

    let action: BrowserAutomationAction = serde_json::from_value(json!({
        "action": "click", "ref": "e3", "button": "left", "clickCount": 2
    }))
    .expect("parses");
    assert_eq!(
        action,
        BrowserAutomationAction::Click {
            reference: "e3".to_owned(),
            button: BrowserMouseButton::Left,
            click_count: 2,
        }
    );
    action.validate().expect("valid");

    let input: BrowserInputEvent = serde_json::from_value(json!({
        "kind": "wheel", "x": 1, "y": 2, "deltaX": 0, "deltaY": -120, "modifiers": 0
    }))
    .expect("parses");
    input.validate().expect("valid");

    let actor = BrowserActor::Agent {
        policy: BrowserAgentPolicy::default(),
    };
    assert_eq!(
        serde_json::to_value(&actor).expect("serializes")["kind"],
        json!("agent")
    );
    assert!(serde_json::from_value::<BrowserTabTarget>(json!({"tabId": "t", "extra": 1})).is_err());
}

#[test]
fn input_and_action_bounds_are_enforced() {
    let oversized = BrowserInputEvent::Text {
        text: "x".repeat(BROWSER_MAX_TEXT_BYTES + 1),
    };
    assert!(oversized.validate().is_err());
    let non_finite = BrowserInputEvent::Mouse {
        action: BrowserMouseAction::Move,
        x: f64::NAN,
        y: 0.0,
        button: BrowserMouseButton::None,
        buttons: 0,
        click_count: 0,
        modifiers: 0,
    };
    assert!(non_finite.validate().is_err());

    let wait_without_condition = BrowserAutomationAction::Wait {
        text: None,
        url_includes: Some(String::new()),
        timeout_ms: 1000,
    };
    assert!(wait_without_condition.validate().is_err());
    let long_wait = BrowserAutomationAction::Wait {
        text: Some("ready".to_owned()),
        url_includes: None,
        timeout_ms: BROWSER_MAX_WAIT_MS + 1,
    };
    assert!(long_wait.validate().is_err());
    let no_button = BrowserAutomationAction::Click {
        reference: "e1".to_owned(),
        button: BrowserMouseButton::None,
        click_count: 1,
    };
    assert!(no_button.validate().is_err());

    assert!(BrowserViewport::DEFAULT.validate().is_ok());
    assert!(
        BrowserViewport {
            width: 100,
            ..BrowserViewport::DEFAULT
        }
        .validate()
        .is_err()
    );
}

#[test]
fn integers_parsed_with_javascript_number_semantics_are_accepted() {
    let input: serde_json::Value = garcon_js::json::from_str(
        r#"{"type":"browser-input","executorId":"local","runtimeId":null,"tabId":"t","event":{"kind":"mouse","action":"down","x":10.5,"y":4,"button":"left","buttons":1,"clickCount":2,"modifiers":8}}"#,
    )
    .expect("parses");
    let message = BrowserStreamClientMessage::deserialize(&input).expect("integral doubles");
    let BrowserStreamClientMessage::BrowserInput { event, .. } = message else {
        panic!("expected input");
    };
    assert_eq!(
        event,
        BrowserInputEvent::Mouse {
            action: BrowserMouseAction::Down,
            x: 10.5,
            y: 4.0,
            button: BrowserMouseButton::Left,
            buttons: 1,
            click_count: 2,
            modifiers: 8,
        }
    );
    for bad in [r#"1.5"#, r#"-1"#, r#"300"#] {
        let value: serde_json::Value = garcon_js::json::from_str(&format!(
            r#"{{"kind":"mouse","action":"down","x":0,"y":0,"button":"left","buttons":1,"clickCount":{bad},"modifiers":0}}"#
        ))
        .expect("parses");
        assert!(BrowserInputEvent::deserialize(&value).is_err(), "{bad}");
    }
}

#[test]
fn trailing_dots_backslashes_and_empty_labels_do_not_slip_past_patterns() {
    let exact = BrowserSitePattern::parse("example.com").expect("parses");
    assert!(exact.matches(&url("https://example.com./")));
    let wildcard = BrowserSitePattern::parse("*.example.com").expect("parses");
    assert!(wildcard.matches(&url("https://api.example.com./x")));
    let loopback = BrowserSitePattern::parse("localhost:3000").expect("parses");
    assert!(loopback.matches(&url("http://localhost.:3000/")));
    let qualified = BrowserSitePattern::parse("example.com.").expect("parses");
    assert!(qualified.matches(&url("https://example.com/")));
    for invalid in [
        "example.com\\foo:8080",
        "*..example.com",
        ".example.com",
        "a..b.com",
        "*.",
        ".",
    ] {
        assert!(BrowserSitePattern::parse(invalid).is_err(), "{invalid}");
    }
    let policy = BrowserAgentPolicy {
        sites: vec![rule("example.com", Some(BrowserPermission::Deny))],
        ..BrowserAgentPolicy::default()
    };
    assert!(!policy.allows(
        &url("https://example.com./"),
        BrowserSitePermissionKind::Access
    ));
}

#[test]
fn viewports_stay_within_the_physical_pixel_budget() {
    let retina_4k = BrowserViewport {
        width: 3840,
        height: 2160,
        device_scale_factor: 1.0,
    };
    assert!(retina_4k.validate().is_ok());
    let oversized = BrowserViewport {
        width: 3840,
        height: 2400,
        device_scale_factor: 3.0,
    };
    assert!(oversized.validate().is_err());
    let scaled = BrowserViewport {
        width: 1920,
        height: 1080,
        device_scale_factor: 2.0,
    };
    assert!(scaled.validate().is_ok());
}

#[test]
fn binary_preview_fixture_and_bounds() {
    let wire = include_bytes!("../../../../contract/fixtures/browser-preview-frame.bin");
    let (header, jpeg) = BrowserPreviewHeader::decode(wire).unwrap();
    assert_eq!(jpeg, [255, 216, 0, 128, 255, 217]);
    assert!(matches!(
        header,
        BrowserPreviewHeader::BrowserFrame { seq: 42, .. }
    ));
    let encoded = header.encode(jpeg).unwrap();
    assert_eq!(
        BrowserPreviewHeader::decode(&encoded),
        Some((header.clone(), jpeg))
    );
    assert!(
        BrowserPreviewClientMessage::deserialize(serde_json::to_value(&header).unwrap()).is_err()
    );
    for end in 0..=wire.len() - jpeg.len() {
        assert!(BrowserPreviewHeader::decode(&wire[..end]).is_none());
    }
    for size in [0u32, 4097, u32::MAX] {
        let mut bad = wire.to_vec();
        bad[..4].copy_from_slice(&size.to_be_bytes());
        assert!(BrowserPreviewHeader::decode(&bad).is_none());
    }
    let mut bad = wire.to_vec();
    bad[5] = 255;
    assert!(BrowserPreviewHeader::decode(&bad).is_none());
    let mut oversized = wire.to_vec();
    oversized.resize(wire.len() - jpeg.len() + BROWSER_MAX_JPEG_BYTES + 1, 0);
    assert!(BrowserPreviewHeader::decode(&oversized).is_none());
    for (field, value) in [
        ("type", json!("browser-frame-ack")),
        ("extra", json!(true)),
        ("watchId", json!("")),
        ("width", json!(-1)),
        ("viewportHeight", json!(-1)),
        ("seq", json!(9007199254740992u64)),
    ] {
        let mut data = serde_json::to_value(&header).unwrap();
        data[field] = value;
        let raw = serde_json::to_vec(&data).unwrap();
        let mut bytes = u32::try_from(raw.len()).unwrap().to_be_bytes().to_vec();
        bytes.extend(raw);
        bytes.extend(jpeg);
        assert!(BrowserPreviewHeader::decode(&bytes).is_none());
    }
}
