use std::time::Duration;

use garcon_contract::browser::{
    BrowserAgentAutomationResponse, BrowserAgentList, BrowserAgentTabResponse,
    BrowserAutomateHttpRequest, BrowserCloseHttpRequest, BrowserCloseResponse,
    BrowserControlHttpRequest, BrowserDialogHttpRequest, BrowserNavigateHttpRequest,
    BrowserOpenHttpRequest,
};
use garcon_js::json;
use http::Method;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::errors::{CliError, CliErrorPhase, CliExitCode};

use super::{GarconClient, GarconClientError, REQUEST_TIMEOUT};

const BROWSER_ACTION_TIMEOUT: Duration = Duration::from_secs(120);
const TABS_ROUTE: &str = "/api/v1/browser/tabs";

pub(crate) fn browser_response_error() -> CliError {
    CliError::new(
        CliErrorPhase::Browser,
        "Garcon returned an invalid browser response",
        CliExitCode::ConnectionFailure,
    )
}

fn request_body(value: &impl Serialize) -> Result<json::Opaque, GarconClientError> {
    serde_json::to_value(value)
        .map(json::Opaque::from)
        .map_err(|error| browser_response_error().with_cause(error).into())
}

fn response<T: DeserializeOwned>(value: Value) -> Result<T, GarconClientError> {
    serde_json::from_value(value).map_err(|error| browser_response_error().with_cause(error).into())
}

impl GarconClient {
    pub async fn list_browser_tabs(
        &self,
        executor_id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserAgentList, GarconClientError> {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("executorId", executor_id)
            .finish();
        let value = self
            .request(
                CliErrorPhase::Browser,
                Method::GET,
                &format!("{TABS_ROUTE}?{query}"),
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        response(value)
    }

    pub async fn open_browser_tab(
        &self,
        request: &BrowserOpenHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserAgentTabResponse, GarconClientError> {
        self.browser_call(
            Method::POST,
            TABS_ROUTE,
            request,
            BROWSER_ACTION_TIMEOUT,
            signal,
        )
        .await
    }

    pub async fn close_browser_tab(
        &self,
        request: &BrowserCloseHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserCloseResponse, GarconClientError> {
        self.browser_call(Method::DELETE, TABS_ROUTE, request, REQUEST_TIMEOUT, signal)
            .await
    }

    pub async fn navigate_browser_tab(
        &self,
        request: &BrowserNavigateHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserAgentTabResponse, GarconClientError> {
        self.browser_call(
            Method::POST,
            "/api/v1/browser/tabs/navigate",
            request,
            BROWSER_ACTION_TIMEOUT,
            signal,
        )
        .await
    }

    pub async fn control_browser_tab(
        &self,
        request: &BrowserControlHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserAgentTabResponse, GarconClientError> {
        self.browser_call(
            Method::POST,
            "/api/v1/browser/tabs/control",
            request,
            REQUEST_TIMEOUT,
            signal,
        )
        .await
    }

    pub async fn answer_browser_dialog(
        &self,
        request: &BrowserDialogHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserAgentTabResponse, GarconClientError> {
        self.browser_call(
            Method::POST,
            "/api/v1/browser/tabs/dialog",
            request,
            REQUEST_TIMEOUT,
            signal,
        )
        .await
    }

    pub async fn automate_browser_tab(
        &self,
        request: &BrowserAutomateHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserAgentAutomationResponse, GarconClientError> {
        self.browser_call(
            Method::POST,
            "/api/v1/browser/tabs/automate",
            request,
            BROWSER_ACTION_TIMEOUT,
            signal,
        )
        .await
    }

    async fn browser_call<T: DeserializeOwned>(
        &self,
        method: Method,
        route: &str,
        request: &impl Serialize,
        timeout: Duration,
        signal: Option<&CancellationToken>,
    ) -> Result<T, GarconClientError> {
        let body = request_body(request)?;
        let value = self
            .request(
                CliErrorPhase::Browser,
                method,
                route,
                Some(&body),
                signal,
                Some(timeout),
            )
            .await?;
        response(value)
    }
}
