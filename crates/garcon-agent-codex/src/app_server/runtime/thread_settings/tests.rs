use std::{cell::RefCell, pin::pin};

use futures::poll;
use garcon_contract::chat_modes::ThinkingMode;
use serde_json::{Map, json};
use tokio::task::LocalSet;

use super::*;
use crate::app_server::{
    client::CodexAppServerClientOptions, request_builders::CodexThreadSettingsSandboxPolicy,
};

#[tokio::test]
async fn reserving_settings_blocks_resume_before_the_application_task_takes_its_mutex() {
    LocalSet::new()
        .run_until(async {
            let (entered, applying) = oneshot::channel();
            let (release, held) = oneshot::channel();
            let guard = RefCell::new(Some((entered, held)));
            let client =
                CodexAppServerClient::new(CodexAppServerClientOptions::new(Rc::new(move |_| {
                    let (entered, held) = guard.take().unwrap();
                    async move {
                        entered.send(()).unwrap();
                        held.await.unwrap();
                        Err("Synthetic settings update failure".into())
                    }
                    .boxed_local()
                })));
            let settings = CodexSourceThreadSettings::new(
                client,
                "thread".into(),
                PermissionMode::Default,
                CodexConfirmedThreadSettings {
                    model: "current-model".into(),
                    service_tier: "default".into(),
                    effort: None,
                    approval_policy: json!("never"),
                    approvals_reviewer: "user".into(),
                    sandbox_policy: CodexThreadSettingsSandboxPolicy {
                        kind: "readOnly".into(),
                        fields: Map::new(),
                    },
                    permission_mode: PermissionMode::Default,
                },
                true,
                Duration::from_secs(3),
            );
            let configured = settings.update(&CodexThreadConfiguration {
                model: "next-model".into(),
                permission_mode: PermissionMode::Default,
                thinking_mode: Some(ThinkingMode::Low),
            });
            let mut resume = pin!(tokio::task::unconstrained(
                settings.wait_for_configuration()
            ));
            assert!(
                poll!(resume.as_mut()).is_pending(),
                "a reserved update must block resume on its first poll"
            );
            applying.await.unwrap();
            assert!(
                poll!(resume.as_mut()).is_pending(),
                "starting the RPC must not release resume"
            );
            release.send(()).unwrap();
            configured.await.unwrap_err();
            resume.await;
            assert!(!settings.has_pending_configuration());
        })
        .await;
}

#[test]
fn only_modes_with_the_same_sandbox_and_approval_policy_share_access() {
    let confined = codex_sandbox_settings(PermissionMode::Default);
    let manual = codex_sandbox_settings(PermissionMode::ManualBypass);
    let full = codex_sandbox_settings(PermissionMode::BypassPermissions);
    assert_eq!(confined, codex_sandbox_settings(PermissionMode::Plan));
    assert_eq!(
        confined,
        codex_sandbox_settings(PermissionMode::AcceptEdits)
    );
    assert_ne!(confined, manual);
    assert_ne!(confined, full);
    assert_ne!(manual, full);
}
