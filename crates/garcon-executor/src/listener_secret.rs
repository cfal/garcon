use garcon_base::private_file::assert_private_file;
use garcon_base::{
    executor_secret::create_executor_secret,
    json_file_store::{FileAccess, JsonFileStore, JsonWriteOptions},
};
use garcon_contract::executors::is_executor_secret;
use garcon_interface::resources::ExecutorResult;
use garcon_js::{json, path::native};
use serde::Serialize;
use serde_json::Value;
use std::path::Path;

use garcon_base::private_file::LISTENER_SECRET_FILE as SECRET_FILE;

fn listener_secret_path(data_dir: &str) -> String {
    native::join(&[data_dir, SECRET_FILE])
}

fn parse_secret(value: &Value) -> ExecutorResult<String> {
    let secret = &value["secret"];
    if json::as_number(&value["version"]) == Some(1.0)
        && is_executor_secret(secret)
        && let Some(secret) = secret.as_str()
    {
        return Ok(secret.to_owned());
    }
    Err("Invalid executor listener credential".into())
}

pub(crate) async fn read_listener_secret(data_dir: &str) -> ExecutorResult<String> {
    let file = listener_secret_path(data_dir);
    assert_private_file(&file).await?;
    let secret = async {
        let bytes = tokio::fs::read(&file).await?;
        parse_secret(&json::parse(&String::from_utf8_lossy(&bytes))?)
    }
    .await;
    secret.map_err(|_: Box<dyn std::error::Error>| {
        "No valid listener credential found; start the listener first".into()
    })
}

pub(crate) async fn load_listener_secret(data_dir: &str) -> ExecutorResult<String> {
    let file = listener_secret_path(data_dir);
    assert_private_file(&file).await?;
    let store = JsonFileStore::default();
    if let Some(secret) = store
        .read_json_state_file(
            Path::new(&file),
            || None,
            |value| parse_secret(&value).map(Some),
        )
        .await?
    {
        return Ok(secret);
    }
    let secret = create_executor_secret()?;
    #[derive(Serialize)]
    struct Credential<'a> {
        version: u8,
        secret: &'a str,
    }
    store
        .write_json_file_atomic(
            Path::new(&file),
            &Credential {
                version: 1,
                secret: &secret,
            },
            JsonWriteOptions {
                access: FileAccess::OwnerOnly,
                ..Default::default()
            },
        )
        .await?;
    Ok(secret)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reuses_the_private_listener_secret_without_revealing_missing_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        assert_eq!(
            read_listener_secret(path).await.unwrap_err().to_string(),
            "No valid listener credential found; start the listener first"
        );
        let secret = load_listener_secret(path).await.unwrap();
        assert!(is_executor_secret(&Value::String(secret.clone())));
        assert_eq!(load_listener_secret(path).await.unwrap(), secret);
        assert_eq!(read_listener_secret(path).await.unwrap(), secret);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = dir.path().join(SECRET_FILE);
            assert_eq!(
                tokio::fs::metadata(&file)
                    .await
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            tokio::fs::set_permissions(file, std::fs::Permissions::from_mode(0o640))
                .await
                .unwrap();
            assert_eq!(
                read_listener_secret(path).await.unwrap_err().to_string(),
                "Credential file must be accessible only to its OS account"
            );
        }
    }
}
