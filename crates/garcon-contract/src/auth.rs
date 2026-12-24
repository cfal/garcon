use std::error::Error;

use garcon_js::{is_safe_integer, trim, utf16};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    error_codes::ErrorCode,
    public_refusal::{ErrorStatus, PublicRefusal},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthUser {
    pub id: String,
    pub username: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthSessionResponse {
    pub success: bool,
    pub user: AuthUser,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuthUserResponse {
    pub user: AuthUser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthStatusResponse {
    pub needs_setup: bool,
    pub is_authenticated: bool,
    pub auth_disabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeUsernameRequest {
    pub current_password: String,
    pub username: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthTokenIdentity {
    pub owner_key: String,
    pub credential_revision: u64,
    pub session_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct LogoutResponse {
    pub success: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AuthValidationError(String);

impl AuthValidationError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    pub fn public_refusal(&self) -> PublicRefusal<'_> {
        PublicRefusal {
            status: ErrorStatus::BAD_REQUEST.as_u16(),
            code: ErrorCode::AUTH_VALIDATION_FAILED.as_str(),
            message: &self.0,
            retryable: false,
        }
    }
}

pub fn auth_validation_refusal<'a>(error: &'a (dyn Error + 'static)) -> Option<PublicRefusal<'a>> {
    error
        .downcast_ref::<AuthValidationError>()
        .map(AuthValidationError::public_refusal)
}

#[derive(Default)]
struct CredentialField(String);

impl<'de> Deserialize<'de> for CredentialField {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        Ok(Self(String::deserialize(input).unwrap_or_default()))
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Credentials {
    username: CredentialField,
    password: CredentialField,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct UsernameChange {
    current_password: CredentialField,
    username: CredentialField,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct PasswordChange {
    current_password: CredentialField,
    new_password: CredentialField,
}

fn auth_fields<T: serde::de::DeserializeOwned>(body: &Value) -> Result<T, AuthValidationError> {
    crate::strict_json::decode(body)
        .map_err(|_| AuthValidationError::new("Unexpected authentication fields."))
}

fn text<'a>(value: &'a str, field: &str) -> Result<&'a str, AuthValidationError> {
    if value.is_empty() {
        return Err(AuthValidationError::new(format!("{field} is required.")));
    }
    Ok(value)
}

pub fn validate_username(value: &Value) -> Result<&str, AuthValidationError> {
    new_username(value.as_str().unwrap_or_default())
}

fn new_username(value: &str) -> Result<&str, AuthValidationError> {
    let username = trim(text(value, "Username")?);
    if username.is_empty()
        || utf16::len(username) > 64
        || username
            .chars()
            .any(|c| matches!(c, '\u{0000}'..='\u{001f}' | '\u{007f}'..='\u{009f}' | '\u{2028}' | '\u{2029}'))
    {
        return Err(AuthValidationError::new("Username must contain 1-64 characters on one line without controls."));
    }
    Ok(username)
}

pub fn validate_password(value: &Value) -> Result<&str, AuthValidationError> {
    new_password(value.as_str().unwrap_or_default())
}

fn new_password(value: &str) -> Result<&str, AuthValidationError> {
    let password = current_password(value)?;
    if utf16::len(password) < 8 {
        return Err(AuthValidationError::new(
            "Password must be at least 8 characters.",
        ));
    }
    Ok(password)
}

fn current_password(value: &str) -> Result<&str, AuthValidationError> {
    let password = text(value, "Password")?;
    if utf16::len(password) > 128 {
        return Err(AuthValidationError::new(
            "Password must be 128 characters or fewer.",
        ));
    }
    Ok(password)
}

impl ChangeUsernameRequest {
    pub fn decode(value: &Value) -> Result<Self, AuthValidationError> {
        let raw: UsernameChange = auth_fields(value)?;
        current_password(&raw.current_password.0)?;
        Ok(Self {
            current_password: raw.current_password.0,
            username: new_username(&raw.username.0)?.to_owned(),
        })
    }
}

impl ChangePasswordRequest {
    pub fn decode(value: &Value) -> Result<Self, AuthValidationError> {
        let raw: PasswordChange = auth_fields(value)?;
        current_password(&raw.current_password.0)?;
        new_password(&raw.new_password.0)?;
        Ok(Self {
            current_password: raw.current_password.0,
            new_password: raw.new_password.0,
        })
    }
}

impl LoginRequest {
    pub fn decode(value: &Value) -> Result<Self, AuthValidationError> {
        let raw: Credentials = auth_fields(value)?;
        text(&raw.username.0, "Username")?;
        current_password(&raw.password.0)?;
        Ok(Self {
            username: raw.username.0,
            password: raw.password.0,
        })
    }

    pub fn decode_registration(value: &Value) -> Result<Self, AuthValidationError> {
        let raw: Credentials = auth_fields(value)?;
        let username = new_username(&raw.username.0)?.to_owned();
        new_password(&raw.password.0)?;
        Ok(Self {
            username,
            password: raw.password.0,
        })
    }
}

pub fn parse_auth_token_identity(value: &Value) -> Option<AuthTokenIdentity> {
    let raw = value.as_object()?;
    let owner_key = raw.get("sub")?.as_str().filter(|owner| !owner.is_empty())?;
    let revision = raw.get("credentialRevision")?.as_f64()?;
    if !is_safe_integer(revision) || revision < 1.0 {
        return None;
    }
    let sid = raw.get("sid")?;
    if !is_auth_session_id(sid) {
        return None;
    }
    Some(AuthTokenIdentity {
        owner_key: owner_key.to_owned(),
        credential_revision: revision as u64,
        session_id: sid.as_str()?.to_owned(),
    })
}

pub fn is_auth_session_id(value: &Value) -> bool {
    value.as_str().is_some_and(|sid| {
        utf16::len(sid) == 64
            && sid
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_an_auth_validation_error_answers_the_auth_validation_refusal() {
        let invalid = LoginRequest::decode(&Value::Null).unwrap_err();
        assert_eq!(
            auth_validation_refusal(&invalid),
            Some(PublicRefusal {
                status: 400,
                code: "AUTH_VALIDATION_FAILED",
                message: "Unexpected authentication fields.",
                retryable: false,
            })
        );
        let message: Box<dyn Error> = "Unexpected authentication fields.".into();
        assert_eq!(auth_validation_refusal(message.as_ref()), None);
        let io = std::io::Error::other("synthetic auth store failure");
        assert_eq!(auth_validation_refusal(&io), None);
    }

    #[test]
    fn credentials_check_shape_before_fields_and_keep_login_distinct_from_registration() {
        for body in [
            json!({"username":null,"password":false,"extra":false}),
            json!({"extra":false,"password":false,"username":null}),
            json!(["user", "password"]),
        ] {
            assert_eq!(
                LoginRequest::decode(&body).unwrap_err().to_string(),
                "Unexpected authentication fields."
            );
        }
        for body in [
            json!({"password":false,"username":[]}),
            json!({"username":[],"password":false}),
        ] {
            assert_eq!(
                LoginRequest::decode(&body).unwrap_err().to_string(),
                "Username is required."
            );
        }
        let body = json!({"username":" user ","password":"x"});
        assert_eq!(LoginRequest::decode(&body).unwrap().username, " user ");
        assert!(LoginRequest::decode_registration(&body).is_err());
    }

    #[test]
    fn separate_credential_contracts_never_admit_a_combined_or_blank_password_update() {
        let input = json!({"currentPassword":" exact ","username":" owner "});
        assert_eq!(
            ChangeUsernameRequest::decode(&input),
            Ok(ChangeUsernameRequest {
                current_password: " exact ".to_owned(),
                username: "owner".to_owned()
            })
        );
        assert!(
            ChangeUsernameRequest::decode(&json!({
                "currentPassword":"password","username":"owner","newPassword":"password-next"
            }))
            .is_err()
        );
        assert_eq!(
            ChangePasswordRequest::decode(&json!({"currentPassword":"password","newPassword":""})),
            Err(AuthValidationError::new("Password is required."))
        );
        assert!(
            ChangePasswordRequest::decode(&json!({
                "currentPassword":"password","newPassword":"password","confirmation":"password"
            }))
            .is_err()
        );
        assert_eq!(validate_password(&json!(" password ")), Ok(" password "));
    }

    #[test]
    fn new_usernames_remain_compatible_with_ticket_labels_and_password_limits_remain_exact() {
        for invalid_name in ["", " ", &"x".repeat(65), "a\nb", "a\u{2028}b", "a\0b"] {
            assert!(validate_username(&json!(invalid_name)).is_err());
        }
        assert_eq!(
            utf16::len(validate_username(&json!("\u{1f600}".repeat(32))).unwrap()),
            64
        );
        assert_eq!(validate_username(&json!("\u{fffd}")), Ok("\u{fffd}"));
        assert_eq!(
            validate_password(&json!("\u{1f600}".repeat(64)))
                .unwrap()
                .encode_utf16()
                .count(),
            128
        );
        assert!(validate_password(&json!("x".repeat(7))).is_err());
        assert!(validate_password(&json!("x".repeat(129))).is_err());
    }

    #[test]
    fn token_identity_metadata_is_validated_not_asserted() {
        let sid = "a".repeat(64);
        let mut claims = json!({"sub":"owner","credentialRevision":1,"sid":sid});
        assert_eq!(
            parse_auth_token_identity(&claims),
            Some(AuthTokenIdentity {
                owner_key: "owner".to_owned(),
                credential_revision: 1,
                session_id: sid.clone(),
            })
        );
        for malformed_sid in [
            Value::Null,
            json!(""),
            json!("a".repeat(63)),
            json!("z".repeat(64)),
        ] {
            claims["sid"] = malformed_sid;
            assert_eq!(parse_auth_token_identity(&claims), None);
        }
        claims["sid"] = json!(sid);
        for revision in [
            json!(0),
            json!(-1),
            json!(0.5),
            json!(9007199254740992_u64),
            json!("1"),
        ] {
            claims["credentialRevision"] = revision;
            assert_eq!(parse_auth_token_identity(&claims), None);
        }
    }
}
