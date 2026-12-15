use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::browser::{
    BrowserAgentPolicy, BrowserAutomationRequest, BrowserAutomationResponse, BrowserCloseRequest,
    BrowserCloseResponse, BrowserControlRequest, BrowserDialogRequest, BrowserEvent, BrowserFrame,
    BrowserInputRequest, BrowserList, BrowserNavigateRequest, BrowserOpenRequest,
    BrowserResizeRequest, BrowserTabResponse, BrowserWatchRequest,
};
use tokio_util::sync::CancellationToken;

use crate::resources::{ExecutorCallOptions, ExecutorResult};

type BrowserAuthority<'a> = &'a dyn Fn() -> ExecutorResult<BrowserAgentPolicy>;

pub enum BrowserCall<'a> {
    Executor(ExecutorCallOptions),
    Controller(BrowserAuthority<'a>),
    CancellableController {
        check: BrowserAuthority<'a>,
        signal: CancellationToken,
    },
}

pub trait BrowserEventSink {
    fn connection_id(&self) -> &str;
    fn send_event(&self, event: &BrowserEvent);
    fn offer_metadata(&self, event: &BrowserEvent) -> bool {
        self.send_event(event);
        true
    }
}

pub trait BrowserFrameSink {
    fn stream_id(&self) -> &str {
        self.route_id()
    }
    fn route_id(&self) -> &str;
    fn offer_frame(&self, frame: &BrowserFrame) -> bool;
}

#[async_trait(?Send)]
pub trait ExecutionBrowserService {
    async fn subscribe(
        &self,
        sink: Rc<dyn BrowserEventSink>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserList>;
    fn unsubscribe(&self, connection_id: &str);
    async fn list(&self, options: Option<BrowserCall<'_>>) -> ExecutorResult<BrowserList>;
    async fn open(
        &self,
        request: BrowserOpenRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse>;
    async fn close(
        &self,
        request: BrowserCloseRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserCloseResponse>;
    async fn navigate(
        &self,
        request: BrowserNavigateRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse>;
    async fn control(
        &self,
        request: BrowserControlRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse>;
    async fn dialog(
        &self,
        request: BrowserDialogRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse>;
    async fn watch(
        &self,
        request: BrowserWatchRequest,
        frames: Rc<dyn BrowserFrameSink>,
    ) -> ExecutorResult<()>;
    fn end_frames(&self, route_id: &str);
    async fn input(&self, request: BrowserInputRequest) -> ExecutorResult<()>;
    async fn resize(&self, request: BrowserResizeRequest) -> ExecutorResult<()>;
    async fn automate(
        &self,
        request: BrowserAutomationRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserAutomationResponse>;
}
