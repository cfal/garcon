use garcon_cases::{CaseError, replay, unknown};
use garcon_js::ManualClock;
use serde::Deserialize;
use serde_json::json;
use std::rc::Rc;

use garcon_stores::auth::passwords::{DefaultPasswords, Passwords};
use garcon_stores::auth::sessions::{
    AUTH_SESSION_LIMIT, AuthBrowserSession, InvalidSessionFile, parse_stored_sessions,
};
use garcon_stores::auth::store::AuthAccountStore;
use garcon_stores::auth::token::AuthTokens;

#[test]
fn stored_session_parser_matches_the_original() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/auth-sessions"),
        |function, args| {
            if function != "parseStoredSessions" {
                return Err(CaseError::unhandled(function));
            }
            let value = unknown(function, args.first())?;
            parse_stored_sessions(value.as_ref())
                .map(|sessions| json!(sessions))
                .map_err(|error| CaseError::new("Error", error.to_string()))
        },
    );
}

#[test]
fn loads_a_registry_at_exactly_the_session_limit_and_refuses_one_more() {
    let registry = |count: usize| {
        json!({"version": 1, "sessions": (0..count)
            .map(|index| json!({"sessionId": format!("{index:064x}"), "ownerKey": "fixture-owner",
                "expiresAtMs": 50_000}))
            .collect::<Vec<_>>()})
    };

    assert_eq!(
        parse_stored_sessions(&registry(AUTH_SESSION_LIMIT)).unwrap(),
        (0..AUTH_SESSION_LIMIT)
            .map(|index| AuthBrowserSession {
                session_id: format!("{index:064x}"),
                owner_key: "fixture-owner".into(),
                expires_at_ms: 50_000,
            })
            .collect::<Vec<_>>()
    );
    assert!(matches!(
        parse_stored_sessions(&registry(AUTH_SESSION_LIMIT + 1)),
        Err(InvalidSessionFile::Registry)
    ));
}

#[derive(Deserialize)]
struct PasswordFixture {
    password: String,
    hash: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthFixture {
    token: String,
    wrong_key: String,
    password: String,
    hashes: Vec<PasswordFixture>,
    owner_key: String,
    session_id: String,
    expires_at_ms: u64,
}

#[tokio::test]
async fn original_and_rust_share_auth_and_session_files_passwords_and_tokens() {
    let root = tempfile::tempdir().unwrap();
    tokio::fs::write(
        root.path().join("auth.json"),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/auth-account.json"
        )),
    )
    .await
    .unwrap();
    tokio::fs::write(
        root.path().join("auth-sessions.json"),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/auth-sessions.json"
        )),
    )
    .await
    .unwrap();
    let fixture: AuthFixture = garcon_js::json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/auth-crypto.json"
    )))
    .unwrap();
    let clock = Rc::new(ManualClock::new(1_700_000_000_000));
    let store = AuthAccountStore::open(root.path().to_str().unwrap(), clock.clone())
        .await
        .unwrap();
    let snapshot = store.snapshot().await.unwrap();
    let passwords = DefaultPasswords;
    let account = snapshot.account.as_ref().unwrap();
    assert!(
        passwords
            .verify(&fixture.password, &account.password_hash)
            .await
            .unwrap()
    );
    assert!(
        !passwords
            .verify(&("a".repeat(72) + "B"), &account.password_hash)
            .await
            .unwrap()
    );
    for probe in &fixture.hashes {
        assert!(
            passwords
                .verify(&probe.password, &probe.hash)
                .await
                .unwrap()
        );
    }
    let tokens = AuthTokens::new("30d".into(), clock.clone());
    let claims = tokens
        .verify_auth_token_claims(&store, Some(&fixture.token))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claims.identity.owner_key, fixture.owner_key);
    assert_eq!(claims.identity.session_id, fixture.session_id);
    assert_eq!(claims.expires_at_ms, fixture.expires_at_ms);
    assert!(
        tokens
            .verify_auth_token_claims(&store, Some(&fixture.wrong_key))
            .await
            .unwrap()
            .is_none()
    );

    let password = "\u{e9}".repeat(37);
    let mut replacement = account.clone();
    replacement.username = "fixture-next".into();
    replacement.credential_revision = 2;
    replacement.password_hash = passwords.hash(&password).await.unwrap();
    store
        .commit(&snapshot, || Ok((replacement, ())))
        .await
        .unwrap();
    assert!(
        tokens
            .verify_auth_token_claims(&store, Some(&fixture.token))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        tokens
            .verify_logout_token(&store, Some(&fixture.token))
            .await
            .unwrap()
            .is_some()
    );
    let updated = store.snapshot().await.unwrap();
    let token = tokens
        .sign_auth_snapshot(
            &updated,
            &AuthBrowserSession {
                owner_key: fixture.owner_key.clone(),
                session_id: fixture.session_id.clone(),
                expires_at_ms: fixture.expires_at_ms,
            },
        )
        .unwrap();
    let (issued, issued_token) = store
        .open_session(&updated, || {
            let (session, token) = tokens.prepare_auth_session(&updated)?;
            Ok((session.clone(), (session, token)))
        })
        .await
        .unwrap();
    for password in ["a".repeat(72), "a".repeat(72) + "A", "hello\0world".into()] {
        let hash = passwords.hash(&password).await.unwrap();
        assert!(hash.starts_with("$2b$12$"));
        assert!(passwords.verify(&password, &hash).await.unwrap());
    }

    let reopened = AuthAccountStore::open(root.path().to_str().unwrap(), clock)
        .await
        .unwrap();
    let state = reopened.snapshot().await.unwrap();
    let account = state.account.as_ref().unwrap();
    assert_eq!(account.owner_key, fixture.owner_key);
    assert_eq!(account.credential_revision, 2);
    assert_eq!(account.username, "fixture-next");
    assert_eq!(
        state.jwt_secret,
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    );
    assert!(
        passwords
            .verify(&password, &account.password_hash)
            .await
            .unwrap()
    );
    assert!(
        !passwords
            .verify(&(password + "x"), &account.password_hash)
            .await
            .unwrap()
    );
    assert!(reopened.is_session_current(
        &fixture.owner_key,
        &fixture.session_id,
        fixture.expires_at_ms
    ));
    assert_ne!(issued.session_id, fixture.session_id);
    assert_eq!(issued.owner_key, fixture.owner_key);
    assert_eq!(issued.expires_at_ms, (1_700_000_000 + 30 * 86_400) * 1000);
    assert!(reopened.is_session_current(
        &issued.owner_key,
        &issued.session_id,
        issued.expires_at_ms
    ));
    let mut validation = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::HS256);
    validation.validate_exp = false;
    for (token, session, expiry) in [
        (&token, &fixture.session_id, fixture.expires_at_ms),
        (&issued_token, &issued.session_id, issued.expires_at_ms),
    ] {
        let wire = jsonwebtoken::decode::<serde_json::Value>(
            token,
            &jsonwebtoken::DecodingKey::from_secret(state.jwt_secret.as_bytes()).unwrap(),
            &validation,
        )
        .unwrap();
        let mut claims = wire.claims;
        let exp = claims.as_object_mut().unwrap().remove("exp").unwrap();
        assert_eq!(exp.as_f64(), Some(expiry as f64 / 1_000.0));
        assert_eq!(
            claims,
            json!({"sub":fixture.owner_key,"credentialRevision":2,"sid":session,"iat":1_700_000_000})
        );
    }
}
