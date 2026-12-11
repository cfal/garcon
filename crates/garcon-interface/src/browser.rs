use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::browser::{
    BrowserAutomationRequest, BrowserAutomationResponse, BrowserCloseRequest, BrowserCloseResponse,
    BrowserControlRequest, BrowserDialogRequest, BrowserEvent, BrowserFrame, BrowserInputRequest,
    BrowserList, BrowserNavigateRequest, BrowserOpenRequest, BrowserResizeRequest,
    BrowserTabResponse, BrowserWatchRequest,
};

use crate::resources::{ExecutorCallOptions, ExecutorResult};

pub trait BrowserEventSink {
    fn connection_id(&self) -> &str;
    fn send_event(&self, event: &BrowserEvent);
}

pub trait BrowserFrameSink {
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
    async fn list(&self, options: Option<ExecutorCallOptions>) -> ExecutorResult<BrowserList>;
    async fn open(
        &self,
        request: BrowserOpenRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserTabResponse>;
    async fn close(
        &self,
        request: BrowserCloseRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserCloseResponse>;
    async fn navigate(
        &self,
        request: BrowserNavigateRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserTabResponse>;
    async fn control(
        &self,
        request: BrowserControlRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserTabResponse>;
    async fn dialog(
        &self,
        request: BrowserDialogRequest,
        options: Option<ExecutorCallOptions>,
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
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserAutomationResponse>;
}
