use std::process::Command;

use super::*;

const TRUSTED_FIXTURE: &str = "GARCON_WSS_PAIR_FIXTURE";

fn secure_options(role: LinkRole) -> WebSocketLinkOptions {
    let mut options = options(role);
    options.no_tls = false;
    options.redial_delays_ms = Some(vec![60_000]);
    options
}

fn tls_files(root: &std::path::Path) {
    let mut authority = rcgen::CertificateParams::new(Vec::new()).unwrap();
    authority.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    authority.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign];
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let ca = authority.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(authority, ca_key);
    let signing_key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".into()])
        .unwrap()
        .signed_by(&signing_key, &issuer)
        .unwrap();
    for (name, pem) in [
        ("ca.pem", ca.pem()),
        ("cert.pem", cert.pem()),
        ("key.pem", signing_key.serialize_pem()),
    ] {
        std::fs::write(root.join(name), pem).unwrap();
    }
}

async fn rejects_wss_before_establishing_a_session(
    options: WebSocketLinkOptions,
    listener: &WebSocketLink,
    address: &str,
) {
    let link = WebSocketLink::new(options).unwrap();
    let (failed, mut errors) = mpsc::unbounded_channel();
    let _off = link.on_error(Rc::new(move |_| {
        let _ = failed.send(());
    }));
    link.dial(address).unwrap();
    assert!(errors.recv().await.is_some());
    assert!(link.current().is_none());
    assert!(listener.current().is_none());
    link.dispose().await;
}

async fn pair_wss_lanes(root: &std::path::Path, trusted: bool) {
    for (dialer_role, listener_role) in [
        (LinkRole::Controller, LinkRole::Worker),
        (LinkRole::Worker, LinkRole::Controller),
    ] {
        let listener = WebSocketLink::new(secure_options(listener_role)).unwrap();
        let address = listener
            .listen(
                0,
                "0.0.0.0",
                Some(ExecutorListenerTls {
                    cert: std::fs::read(root.join("cert.pem")).unwrap(),
                    key: std::fs::read(root.join("key.pem")).unwrap(),
                }),
            )
            .await
            .unwrap();
        assert!(address.starts_with("wss://127.0.0.1:"));
        if !trusted {
            rejects_wss_before_establishing_a_session(
                secure_options(dialer_role),
                &listener,
                &address,
            )
            .await;
            let mut wrong_key = secure_options(dialer_role);
            wrong_key.secret = URL_SAFE_NO_PAD.encode([9; 32]);
            wrong_key.allow_unverified_tls = true;
            rejects_wss_before_establishing_a_session(wrong_key, &listener, &address).await;
        }
        let mut options = secure_options(dialer_role);
        options.allow_unverified_tls = !trusted;
        let dialer = WebSocketLink::new(options).unwrap();
        dialer.dial(&address).unwrap();
        let (local, remote) = tokio::join!(dialer.ready(), listener.ready());
        let (local, remote) = (local.unwrap(), remote.unwrap());
        assert_eq!(local.id, remote.id);
        let bulk = uuid::Uuid::new_v4().to_string();
        dialer.prepare_bulk(&local, bulk.clone()).unwrap();
        listener.prepare_bulk(&remote, bulk.clone()).unwrap();
        dialer.dial_bulk(&local, &bulk).unwrap();
        let (outgoing, incoming) = loop {
            if let (Some(left), Some(right)) = (dialer.bulk(), listener.bulk())
                && left.connected()
                && right.connected()
            {
                assert_eq!(left.id, bulk);
                assert_eq!(right.id, bulk);
                assert_eq!(left.primary_session_id, local.id);
                assert_eq!(right.primary_session_id, remote.id);
                break (left, right);
            }
            sleep(Duration::from_millis(2)).await;
        };
        let (send, mut messages) = mpsc::unbounded_channel();
        let _off = incoming.on_message(Rc::new(move |message| {
            send.send(message.to_owned()).unwrap();
            Ok(())
        }));
        outgoing.send("synthetic bulk message".into()).unwrap();
        assert_eq!(
            messages.recv().await.as_deref(),
            Some("synthetic bulk message")
        );
        dialer.dispose().await;
        listener.dispose().await;
    }
}

#[tokio::test]
async fn controller_and_worker_pair_wss_lanes_with_trusted_or_explicitly_unverified_tls() {
    if let Some(root) = std::env::var_os(TRUSTED_FIXTURE) {
        LocalSet::new()
            .run_until(timeout(
                Duration::from_secs(10),
                pair_wss_lanes(std::path::Path::new(&root), true),
            ))
            .await
            .unwrap();
        return;
    }
    let root = tempfile::tempdir().unwrap();
    tls_files(root.path());
    LocalSet::new()
        .run_until(timeout(
            Duration::from_secs(10),
            pair_wss_lanes(root.path(), false),
        ))
        .await
        .unwrap();

    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "websocket_link::tests::tls::controller_and_worker_pair_wss_lanes_with_trusted_or_explicitly_unverified_tls"])
        .env(TRUSTED_FIXTURE, root.path())
        .env("NODE_EXTRA_CA_CERTS", root.path().join("ca.pem"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn certificate_opt_out_cannot_opt_in_to_ws_transport() {
    LocalSet::new()
        .run_until(async {
            let mut options = secure_options(LinkRole::Worker);
            options.allow_unverified_tls = true;
            let link = WebSocketLink::new(options).unwrap();
            let error = link.dial("ws://127.0.0.1:1/executor").unwrap_err();
            assert!(error.to_string().contains("require TLS"));
            link.dispose().await;
        })
        .await;
}
