use garcon_base::domain_error::DomainError;
use garcon_contract::browser::{BROWSER_MAX_TABS, BrowserContractError};
use garcon_contract::error_codes::ErrorCode;

use super::cdp::CdpError;

pub(super) fn unsupported() -> DomainError {
    DomainError::new(
        ErrorCode::BROWSER_UNSUPPORTED,
        "Browser tabs require a Linux or macOS executor.",
        501,
        false,
    )
}

pub(super) fn unavailable(reason: impl Into<String>) -> DomainError {
    DomainError::new(ErrorCode::BROWSER_UNAVAILABLE, reason, 503, true)
}

pub(super) fn tab_not_found(tab_id: &str) -> DomainError {
    DomainError::new(
        ErrorCode::BROWSER_TAB_NOT_FOUND,
        format!("Browser tab {tab_id} is not open. List tabs to see the open ones."),
        404,
        false,
    )
}

pub(super) fn tab_limit() -> DomainError {
    DomainError::new(
        ErrorCode::BROWSER_TAB_LIMIT,
        format!(
            "This executor already has {BROWSER_MAX_TABS} browser tabs open. Close one before opening another."
        ),
        409,
        false,
    )
}

pub(super) fn runtime_changed() -> DomainError {
    DomainError::new(
        ErrorCode::BROWSER_RUNTIME_CHANGED,
        "The executor restarted, so its earlier browser tabs are gone. List tabs again.",
        409,
        false,
    )
}

pub(super) fn user_in_control() -> DomainError {
    DomainError::new(
        ErrorCode::BROWSER_USER_IN_CONTROL,
        "A person controls this browser tab. Open your own tab, or ask them to let the agent continue.",
        409,
        false,
    )
}

pub(super) fn agent_in_control() -> DomainError {
    DomainError::new(
        ErrorCode::BROWSER_AGENT_IN_CONTROL,
        "An agent controls this browser tab. Take control to use it.",
        409,
        false,
    )
}

pub(super) fn site_denied(what: &str, url: &str) -> DomainError {
    DomainError::new(
        ErrorCode::BROWSER_SITE_DENIED,
        format!(
            "The browser site policy does not allow agent {what} on {url}. A person can change the policy in Garcon under Settings, Browser."
        ),
        403,
        false,
    )
}

pub(super) fn stale_ref(reference: &str) -> DomainError {
    DomainError::new(
        ErrorCode::BROWSER_STALE_REF,
        format!(
            "Element ref {reference} is not in the tab's latest snapshot. Take a new snapshot and use its refs."
        ),
        409,
        false,
    )
}

pub(super) fn action_failed(message: impl Into<String>) -> DomainError {
    DomainError::new(ErrorCode::BROWSER_ACTION_FAILED, message, 422, false)
}

pub(super) fn dialog_open() -> DomainError {
    action_failed(
        "A JavaScript dialog is open in this tab. Answer it with the dialog command before acting on the page.",
    )
}

pub(super) fn timeout(message: impl Into<String>) -> DomainError {
    DomainError::new(ErrorCode::BROWSER_TIMEOUT, message, 504, true)
}

pub(super) fn wait_timed_out(message: impl Into<String>) -> DomainError {
    DomainError::new(ErrorCode::BROWSER_TIMEOUT, message, 422, true)
}

pub(super) fn cancelled() -> DomainError {
    action_failed("The browser request was cancelled.")
}

pub(super) fn validation(error: BrowserContractError) -> DomainError {
    DomainError::new_validation(error.message)
}

pub(super) fn from_cdp(error: CdpError) -> DomainError {
    match error {
        CdpError::Closed => unavailable("The executor's browser stopped. Open the tab again."),
        CdpError::Timeout(method) => {
            timeout(format!("The browser did not answer {method} in time."))
        }
        CdpError::Protocol { message, .. } => action_failed(message),
    }
}
