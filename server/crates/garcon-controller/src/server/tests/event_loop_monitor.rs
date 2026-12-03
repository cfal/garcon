use std::time::Duration;

use tokio::sync::mpsc;

use super::agent_command_faults::provider::{Local, Provider};
use super::*;

const ROUTE: &str = "/api/v1/projects/resolve";

struct StallLog(mpsc::UnboundedSender<String>);

impl Logger for StallLog {
    fn debug(&self, _: &str) {}
    fn info(&self, _: &str) {}
    fn warn(&self, message: &str) {
        if message.starts_with("Event loop stalled") {
            let _ = self.0.send(message.to_owned());
        }
    }
    fn error(&self, _: &str) {}
}

#[tokio::test]
async fn the_controller_reports_an_event_loop_stall_with_the_active_route() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut config = config(root.path());
            config.auth_disabled = true;
            let base = root.path().to_str().unwrap().to_owned();
            let (report, mut reported) = mpsc::unbounded_channel();
            let local = Local::new(base, &Rc::new(Provider::default()))
                .with_project_inspect(Rc::new(|| std::thread::sleep(Duration::from_millis(450))));
            let controller = Controller::start_with_resources(
                config,
                async move |_| Ok(Some(Rc::new(local) as Rc<dyn ExecutionRuntimeApi>)),
                ControllerResources::default(),
                Rc::new(StallLog(report)),
                bind_listener,
            )
            .await
            .unwrap();
            let (status, _) =
                get_fixture_route(&controller, &format!("{ROUTE}?projectPath=%2Fsynthetic")).await;
            let warning = tokio::time::timeout(Duration::from_secs(2), async {
                while let Some(warning) = reported.recv().await {
                    if warning.contains(ROUTE) {
                        return warning;
                    }
                }
                panic!("stall reporter closed before it named the route");
            })
            .await;
            controller.shutdown().await.unwrap();
            let warning = warning.expect("controller did not name the blocked HTTP route");
            assert!(status.starts_with("HTTP/1.1 200 "), "{status}");
            assert!(warning.contains(&format!("GET {ROUTE}")), "{warning}");
            assert!(!warning.contains("synthetic"), "{warning}");
        })
        .await;
}
