use std::{env, time::Duration};

use tokio::{io::AsyncReadExt, time::timeout};
use windows_sys::Win32::Security::{
    ImpersonateLoggedOnUser, LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, LogonUserW,
    RevertToSelf,
};

use crate::Endpoint;

use super::*;

#[tokio::test]
async fn native_pipe_names_resolve_root_aliases_and_separate_unicode_roots_and_roles() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("data-\u{e9}");
    let other = parent.path().join("other");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&other).unwrap();
    let controller = address(&root, RuntimeKind::Controller).await.unwrap();
    let alias = address(&parent.path().join("DATA-\u{e9}"), RuntimeKind::Controller)
        .await
        .unwrap();
    assert_eq!(controller.name, alias.name);
    assert_ne!(
        controller.name,
        address(&root, RuntimeKind::Executor).await.unwrap().name
    );
    assert_ne!(
        controller.name,
        address(&other, RuntimeKind::Controller).await.unwrap().name
    );
}

struct Impersonating;

impl Impersonating {
    fn enter(token: &OwnedHandle) -> Self {
        // SAFETY: The real logon token is live. The guard reverts before any await.
        let result = unsafe { ImpersonateLoggedOnUser(token.as_raw_handle()) };
        assert_ne!(
            result,
            0,
            "could not impersonate test account: {}",
            io::Error::last_os_error()
        );
        Self
    }
}

impl Drop for Impersonating {
    fn drop(&mut self) {
        // SAFETY: This thread owns the impersonation from Impersonating::enter.
        if unsafe { RevertToSelf() } == 0 {
            std::process::abort();
        }
    }
}

fn logon(user: &OsStr, password: &OsStr) -> OwnedHandle {
    let (user, domain, password) = (wide(user), wide("."), wide(password));
    let mut token = null_mut();
    // SAFETY: The account strings and token output are valid for this call.
    let result = unsafe {
        LogonUserW(
            user.as_ptr(),
            domain.as_ptr(),
            password.as_ptr(),
            LOGON32_LOGON_INTERACTIVE,
            LOGON32_PROVIDER_DEFAULT,
            &mut token,
        )
    };
    assert_ne!(
        result,
        0,
        "could not log on the second real account: {}",
        io::Error::last_os_error()
    );
    // SAFETY: LogonUserW returned an owned, live token.
    unsafe { OwnedHandle::from_raw_handle(token) }
}

#[tokio::test]
async fn real_second_account_cannot_open_private_pipe_or_receive_http_from_client() {
    let Some(user) = env::var_os("GARCON_IPC_TEST_ACCOUNT") else {
        assert!(env::var_os("GARCON_IPC_REQUIRE_SECOND_ACCOUNT").is_none());
        eprintln!("two-account check requires the Windows smoke account fixture");
        return;
    };
    let password = env::var_os("GARCON_IPC_TEST_PASSWORD").unwrap();
    let token = logon(&user, &password);
    let foreign_sid = token_sid(&token).unwrap();
    let root = tempfile::tempdir().unwrap();
    for role in [RuntimeKind::Controller, RuntimeKind::Executor] {
        let endpoint = Endpoint::resolve(root.path(), role).await.unwrap();
        let owner_sid = &endpoint.address.sid;
        assert_ne!(owner_sid, &foreign_sid);
        // The two SIDs are evidence; no account passwords or tokens are logged.
        eprintln!("IPC test role={role:?} owner={owner_sid} second={foreign_sid}");
        let mut listener = endpoint.listen().await.unwrap();
        {
            let _impersonation = Impersonating::enter(&token);
            assert!(matches!(
                open_pipe(&endpoint.address),
                Err(Error::PermissionDenied(_))
            ));
        }
        let (server, client) = timeout(Duration::from_secs(15), async {
            tokio::join!(listener.accept(), endpoint.connect(None))
        })
        .await
        .unwrap();
        drop(server.unwrap());
        drop(client.unwrap());
        listener.close().await.unwrap();
        assert!(
            !endpoint.is_present().await.unwrap(),
            "owner name was not released"
        );

        {
            let _impersonation = Impersonating::enter(&token);
            let control = Address {
                name: format!("{}-second-account-control", endpoint.address.name),
                sid: foreign_sid.clone(),
            };
            drop(create_private(&control, true).expect("second account can create a fresh pipe"));
            eprintln!("second account created a fresh private pipe");
        }
        let mut impostor = {
            let _impersonation = Impersonating::enter(&token);
            let sddl = format!("O:{foreign_sid}D:P(A;;FA;;;{foreign_sid})(A;;FA;;;{owner_sid})");
            create_pipe(
                &endpoint.address,
                true,
                &security_descriptor(&sddl).unwrap(),
            )
            .expect("second account must be able to create the now-absent name")
        };
        assert!(
            endpoint.listen().await.is_err(),
            "the foreign pipe retained the first instance"
        );
        let witness = async {
            impostor.connect().await.unwrap();
            let mut byte = [0; 1];
            match impostor.read(&mut byte).await {
                Ok(0) => {}
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {}
                other => {
                    panic!("foreign pipe received application bytes or unexpected error: {other:?}")
                }
            }
        };
        let rejected = async {
            assert!(matches!(
                endpoint.connect(None).await,
                Err(Error::PeerMismatch)
            ));
        };
        timeout(Duration::from_secs(15), async {
            tokio::join!(witness, rejected);
        })
        .await
        .unwrap();
        Listener {
            address: endpoint.address.clone(),
            next: impostor,
        }
        .close()
        .await
        .unwrap();
        endpoint.listen().await.unwrap().close().await.unwrap();
    }
}
