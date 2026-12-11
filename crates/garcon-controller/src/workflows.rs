mod authoring;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the live run service composes the driver next")
)]
mod driver;
mod evaluation_worker;
mod evaluator;
#[expect(dead_code, reason = "the run service composes launch planning next")]
mod launch;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the live launch service composes preview next")
)]
mod preview;
mod replay;
mod settlement;

use std::{rc::Rc, sync::Arc};

use garcon_http::{
    compose_routes::RouteMap, http_route_types::Route,
    routes::workflows::create_workflow_authoring_routes,
};

use authoring::{AUTHORING_BUDGET, WorkflowAuthoringService};
use evaluator::LuaWorkflowEvaluator;

pub(crate) struct WorkflowFeatures {
    authoring: Rc<WorkflowAuthoringService>,
    routes: RouteMap<Route>,
}

impl WorkflowFeatures {
    pub(crate) fn compose() -> Self {
        let authoring = Rc::new(WorkflowAuthoringService::new(
            Arc::new(LuaWorkflowEvaluator),
            AUTHORING_BUDGET,
        ));
        Self {
            routes: create_workflow_authoring_routes(authoring.clone()),
            authoring,
        }
    }

    pub(crate) fn routes(&self) -> &RouteMap<Route> {
        &self.routes
    }

    pub(crate) async fn close(&self) {
        self.authoring.close().await;
    }
}
