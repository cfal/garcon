use std::io::Write;

use base64::{Engine, engine::general_purpose::STANDARD};

use garcon_contract::browser::{
    BrowserAutomateHttpRequest, BrowserAutomationAction, BrowserAutomationResponse,
    BrowserAutomationResult, BrowserCloseHttpRequest, BrowserCloseResponse, BrowserControlAction,
    BrowserControlHttpRequest, BrowserDialogHttpRequest, BrowserList, BrowserNavigateHttpRequest,
    BrowserOpenHttpRequest, BrowserTab, BrowserTabResponse,
};
use garcon_js::path::native;
use serde::Serialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    args::{
        browser::{BrowserCliCommand, BrowserOperation},
        executor_path::is_absolute_executor_path,
    },
    client::{
        GarconClient, GarconClientError, browser_response_error, is_definitive_mutation_rejection,
    },
    errors::{CliError, CliErrorPhase, CliExitCode, argument_error},
    output::{
        CliOutput,
        atomic_document::{
            DocumentOutput, publish_atomic_bytes, refuse_directory_output,
            refuse_existing_document_output,
        },
        terminal::{terminal_body, terminal_line},
        text_table::format_text_table,
    },
};

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

#[async_trait::async_trait(?Send)]
pub trait BrowserCommandClient {
    fn default_executor_id(&self) -> &str;
    async fn list_browser_tabs(
        &self,
        executor_id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserList, GarconClientError>;
    async fn open_browser_tab(
        &self,
        request: &BrowserOpenHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserTabResponse, GarconClientError>;
    async fn close_browser_tab(
        &self,
        request: &BrowserCloseHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserCloseResponse, GarconClientError>;
    async fn navigate_browser_tab(
        &self,
        request: &BrowserNavigateHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserTabResponse, GarconClientError>;
    async fn control_browser_tab(
        &self,
        request: &BrowserControlHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserTabResponse, GarconClientError>;
    async fn answer_browser_dialog(
        &self,
        request: &BrowserDialogHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserTabResponse, GarconClientError>;
    async fn automate_browser_tab(
        &self,
        request: &BrowserAutomateHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserAutomationResponse, GarconClientError>;
}

#[async_trait::async_trait(?Send)]
impl BrowserCommandClient for GarconClient {
    fn default_executor_id(&self) -> &str {
        self.default_executor_id()
    }
    async fn list_browser_tabs(
        &self,
        executor_id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserList, GarconClientError> {
        self.list_browser_tabs(executor_id, signal).await
    }
    async fn open_browser_tab(
        &self,
        request: &BrowserOpenHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserTabResponse, GarconClientError> {
        self.open_browser_tab(request, signal).await
    }
    async fn close_browser_tab(
        &self,
        request: &BrowserCloseHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserCloseResponse, GarconClientError> {
        self.close_browser_tab(request, signal).await
    }
    async fn navigate_browser_tab(
        &self,
        request: &BrowserNavigateHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserTabResponse, GarconClientError> {
        self.navigate_browser_tab(request, signal).await
    }
    async fn control_browser_tab(
        &self,
        request: &BrowserControlHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserTabResponse, GarconClientError> {
        self.control_browser_tab(request, signal).await
    }
    async fn answer_browser_dialog(
        &self,
        request: &BrowserDialogHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserTabResponse, GarconClientError> {
        self.answer_browser_dialog(request, signal).await
    }
    async fn automate_browser_tab(
        &self,
        request: &BrowserAutomateHttpRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<BrowserAutomationResponse, GarconClientError> {
        self.automate_browser_tab(request, signal).await
    }
}

fn browser_error(message: impl Into<String>) -> CliError {
    CliError::new(
        CliErrorPhase::Browser,
        message,
        CliExitCode::ConnectionFailure,
    )
}

fn interrupted() -> GarconClientError {
    CliError::new(
        CliErrorPhase::Browser,
        "terminal interrupted",
        CliExitCode::Interrupted,
    )
    .into()
}

fn write_error(error: impl std::error::Error + 'static) -> GarconClientError {
    browser_error(error.to_string()).with_cause(error).into()
}

pub async fn run_browser_command(
    command: &BrowserCliCommand,
    client: &dyn BrowserCommandClient,
    output: &mut CliOutput<impl Write, impl Write>,
    cwd: &str,
    signal: Option<&CancellationToken>,
    on_submission: impl FnOnce(),
) -> Result<(), GarconClientError> {
    let executor_id = command
        .executor_id
        .as_deref()
        .unwrap_or(client.default_executor_id());
    let json = command.json;
    match &command.operation {
        BrowserOperation::Tabs => {
            let list = client.list_browser_tabs(executor_id, signal).await?;
            return write_tabs(output, executor_id, &list, json);
        }
        BrowserOperation::Screenshot {
            tab_id,
            output_path,
            force,
        } => {
            let target = BrowserTarget {
                executor_id,
                tab_id,
            };
            return screenshot(target, output_path, *force, client, output, json, signal).await;
        }
        BrowserOperation::Automate { tab_id, action } if !command.operation.mutates() => {
            let request = BrowserTarget {
                executor_id,
                tab_id,
            }
            .automate(action.clone());
            let response = client.automate_browser_tab(&request, signal).await?;
            return write_automation(output, &response, json);
        }
        _ => {}
    }
    let operation = resolve_upload_paths(&command.operation, executor_id, client, cwd)?;
    if signal.is_some_and(CancellationToken::is_cancelled) {
        return Err(interrupted());
    }
    on_submission();
    mutate(&operation, executor_id, client, output, json, signal)
        .await
        .map_err(unknown_outcome)
}

#[derive(Clone, Copy)]
struct BrowserTarget<'a> {
    executor_id: &'a str,
    tab_id: &'a str,
}

impl BrowserTarget<'_> {
    fn automate(self, action: BrowserAutomationAction) -> BrowserAutomateHttpRequest {
        BrowserAutomateHttpRequest {
            executor_id: self.executor_id.to_owned(),
            runtime_id: None,
            tab_id: self.tab_id.to_owned(),
            action,
        }
    }
}

fn resolve_upload_paths(
    operation: &BrowserOperation,
    executor_id: &str,
    client: &dyn BrowserCommandClient,
    cwd: &str,
) -> Result<BrowserOperation, CliError> {
    let BrowserOperation::Automate {
        tab_id,
        action: BrowserAutomationAction::Upload { reference, paths },
    } = operation
    else {
        return Ok(operation.clone());
    };
    let paths = if executor_id == client.default_executor_id() {
        paths
            .iter()
            .map(|path| native::resolve(cwd, &[path]))
            .collect()
    } else if paths
        .iter()
        .all(|path| is_absolute_executor_path(&json!(path)))
    {
        paths.clone()
    } else {
        return Err(argument_error(
            "uploads to a tab on another executor require absolute paths on that executor",
        ));
    };
    Ok(BrowserOperation::Automate {
        tab_id: tab_id.clone(),
        action: BrowserAutomationAction::Upload {
            reference: reference.clone(),
            paths,
        },
    })
}

async fn mutate(
    operation: &BrowserOperation,
    executor_id: &str,
    client: &dyn BrowserCommandClient,
    output: &mut CliOutput<impl Write, impl Write>,
    json: bool,
    signal: Option<&CancellationToken>,
) -> Result<(), GarconClientError> {
    let executor = executor_id.to_owned();
    match operation {
        BrowserOperation::Open { url } => {
            let request = BrowserOpenHttpRequest {
                executor_id: executor,
                url: url.clone(),
                viewport: None,
            };
            write_tab(
                output,
                &client.open_browser_tab(&request, signal).await?,
                json,
            )
        }
        BrowserOperation::Close { tab_id } => {
            let request = BrowserCloseHttpRequest {
                executor_id: executor,
                runtime_id: None,
                tab_id: tab_id.clone(),
            };
            let response = client.close_browser_tab(&request, signal).await?;
            if json {
                return write_json(output, &response);
            }
            let state = if response.closed {
                "closed"
            } else {
                "was not open"
            };
            output
                .result(&format!("tab {} {state}", terminal_line(&response.tab_id)))
                .map_err(write_error)
        }
        BrowserOperation::Navigate { tab_id, navigation } => {
            let request = BrowserNavigateHttpRequest {
                executor_id: executor,
                runtime_id: None,
                tab_id: tab_id.clone(),
                navigation: navigation.clone(),
            };
            write_tab(
                output,
                &client.navigate_browser_tab(&request, signal).await?,
                json,
            )
        }
        BrowserOperation::Release { tab_id } => {
            let request = BrowserControlHttpRequest {
                executor_id: executor,
                runtime_id: None,
                tab_id: tab_id.clone(),
                action: BrowserControlAction::Release,
            };
            write_tab(
                output,
                &client.control_browser_tab(&request, signal).await?,
                json,
            )
        }
        BrowserOperation::Dialog {
            tab_id,
            accept,
            prompt_text,
        } => {
            let request = BrowserDialogHttpRequest {
                executor_id: executor,
                runtime_id: None,
                tab_id: tab_id.clone(),
                accept: *accept,
                prompt_text: prompt_text.clone(),
            };
            write_tab(
                output,
                &client.answer_browser_dialog(&request, signal).await?,
                json,
            )
        }
        BrowserOperation::Automate { tab_id, action } => {
            let request = BrowserTarget {
                executor_id,
                tab_id,
            }
            .automate(action.clone());
            let response = client.automate_browser_tab(&request, signal).await?;
            write_automation(output, &response, json)
        }
        BrowserOperation::Tabs | BrowserOperation::Screenshot { .. } => {
            Err(browser_error("this browser command does not change a tab").into())
        }
    }
}

fn unknown_outcome(error: GarconClientError) -> GarconClientError {
    let unsupported = matches!(&error, GarconClientError::Http(error)
        if error.error_code.as_deref() == Some("BROWSER_UNSUPPORTED"));
    if unsupported || is_definitive_mutation_rejection(&error) {
        return error;
    }
    browser_error(format!(
        "{}; the browser action may have run. Inspect the tab with `browser tabs` or `browser snapshot` before retrying. No automatic retry was made.",
        error.diagnostic().message
    ))
    .with_cause(error)
    .into()
}

async fn screenshot(
    target: BrowserTarget<'_>,
    output_path: &str,
    force: bool,
    client: &dyn BrowserCommandClient,
    output: &mut CliOutput<impl Write, impl Write>,
    json: bool,
    signal: Option<&CancellationToken>,
) -> Result<(), GarconClientError> {
    let document = DocumentOutput {
        output_path,
        phase: CliErrorPhase::Browser,
        noun: "screenshot",
        no_overwrite_hint: None,
    };
    if force {
        refuse_directory_output(document).await?;
    } else {
        refuse_existing_document_output(document).await?;
    }
    let response = client
        .automate_browser_tab(
            &target.automate(BrowserAutomationAction::Screenshot),
            signal,
        )
        .await?;
    let BrowserAutomationResult::Screenshot {
        png_base64,
        width,
        height,
    } = &response.result
    else {
        return Err(browser_response_error().into());
    };
    let png = STANDARD
        .decode(png_base64)
        .ok()
        .filter(|png| png.starts_with(PNG_SIGNATURE))
        .ok_or_else(browser_response_error)?;
    if signal.is_some_and(CancellationToken::is_cancelled) {
        return Err(interrupted());
    }
    publish_atomic_bytes(
        document,
        &png,
        force,
        "garcon-screenshot",
        signal,
        Uuid::new_v4,
    )
    .await?;
    if json {
        return write_json(
            output,
            &json!({
                "runtimeId": response.runtime_id,
                "tab": response.tab,
                "screenshot": {"path": output_path, "width": width, "height": height, "bytes": png.len()},
            }),
        );
    }
    output
        .result(&format!(
            "screenshot: {} ({width}x{height}, {} bytes)\n{}",
            terminal_line(output_path),
            png.len(),
            tab_lines(&response.tab)
        ))
        .map_err(write_error)
}

fn write_json(
    output: &mut CliOutput<impl Write, impl Write>,
    value: &impl Serialize,
) -> Result<(), GarconClientError> {
    let text = serde_json::to_string(value).map_err(write_error)?;
    output.result(&terminal_line(&text)).map_err(write_error)
}

fn write_tabs(
    output: &mut CliOutput<impl Write, impl Write>,
    executor_id: &str,
    list: &BrowserList,
    json: bool,
) -> Result<(), GarconClientError> {
    if json {
        return write_json(output, list);
    }
    if !list.available {
        let reason = list
            .unavailable_reason
            .as_deref()
            .unwrap_or("no reason was reported");
        output
            .diagnostic(&format!(
                "browser unavailable on executor {executor_id}: {reason}"
            ))
            .map_err(write_error)?;
    }
    if list.tabs.is_empty() {
        return output
            .result(&format!(
                "no browser tabs are open on executor {}",
                terminal_line(executor_id)
            ))
            .map_err(write_error);
    }
    let rows = list
        .tabs
        .iter()
        .map(|tab| {
            vec![
                tab.tab_id.clone(),
                wire_name(tab.holder),
                wire_name(tab.opened_by),
                tab.url.clone(),
                tab.title.clone(),
            ]
        })
        .collect::<Vec<_>>();
    let headings = ["TAB", "HOLDER", "OPENED BY", "URL", "TITLE"].map(str::to_owned);
    output
        .result(&format_text_table(&headings, &rows))
        .map_err(write_error)
}

fn write_tab(
    output: &mut CliOutput<impl Write, impl Write>,
    response: &BrowserTabResponse,
    json: bool,
) -> Result<(), GarconClientError> {
    if json {
        return write_json(output, response);
    }
    output
        .result(&tab_lines(&response.tab))
        .map_err(write_error)
}

fn write_automation(
    output: &mut CliOutput<impl Write, impl Write>,
    response: &BrowserAutomationResponse,
    json: bool,
) -> Result<(), GarconClientError> {
    if json {
        return write_json(output, response);
    }
    let tab = tab_lines(&response.tab);
    let (text, truncation) = match &response.result {
        BrowserAutomationResult::Done => (tab, None),
        BrowserAutomationResult::Snapshot {
            text, truncated, ..
        } => (
            format!("{tab}\n\n{}", terminal_body(text)),
            truncated.then_some(
                "the snapshot was truncated at 20,000 characters; scroll or narrow the page and take another snapshot",
            ),
        ),
        BrowserAutomationResult::Evaluated {
            value_json,
            truncated,
        } => (
            format!(
                "{tab}\nvalue: {}",
                value_json
                    .as_deref()
                    .map_or_else(|| "undefined".to_owned(), terminal_line)
            ),
            truncated.then_some("the evaluation result was truncated at 64 KiB"),
        ),
        BrowserAutomationResult::Screenshot { .. } => return Err(browser_response_error().into()),
    };
    output.result(&text).map_err(write_error)?;
    if let Some(notice) = truncation {
        output.diagnostic(notice).map_err(write_error)?;
    }
    Ok(())
}

fn tab_lines(tab: &BrowserTab) -> String {
    let mut lines = vec![
        format!("tab: {}", terminal_line(&tab.tab_id)),
        format!("url: {}", terminal_line(&tab.url)),
        format!("title: {}", terminal_line(&tab.title)),
        format!("holder: {}", wire_name(tab.holder)),
    ];
    if tab.loading {
        lines.push("loading: true".into());
    }
    if let Some(dialog) = &tab.dialog {
        lines.push(format!(
            "dialog: {} {}",
            wire_name(dialog.kind),
            terminal_line(&dialog.message)
        ));
    }
    for download in &tab.downloads {
        lines.push(format!(
            "download: {} {} {}",
            wire_name(download.state),
            terminal_line(&download.file_name),
            download
                .path
                .as_deref()
                .map_or_else(|| "-".to_owned(), terminal_line)
        ));
    }
    lines.join("\n")
}

fn wire_name(value: impl Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}
