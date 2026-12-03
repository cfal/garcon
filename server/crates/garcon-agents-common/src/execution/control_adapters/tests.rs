use tokio::{task::LocalSet, time::sleep};

use super::*;
use crate::execution::producer_adapter::tests::{Fixture, new_ids};

struct CapturesTargets;

#[async_trait(?Send)]
impl RuntimeSteering for CapturesTargets {
    fn capture_target(&self, agent_session_id: &str) -> Option<RuntimeSteerTarget> {
        assert_eq!(agent_session_id, "session-1");
        Some(Rc::new(()))
    }

    async fn steer(&self, _: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        panic!("capture must not dispatch steering")
    }
}

#[tokio::test(start_paused = true)]
async fn a_full_steering_table_rejects_without_arming_an_orphaned_timer() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.start().await.unwrap();
            let steering = Steering::new(fixture.adapter, Rc::new(CapturesTargets), new_ids());
            let context = fixture.source.context;
            let request = AgentSteerTargetRequest {
                chat_id: context.chat_id,
                agent_session_id: "session-1".into(),
                native_session: None,
                producer_binding: context.producer_binding,
                expected_run_id: context.run_id,
            };
            for _ in 0..256 {
                assert!(
                    steering
                        .capture_target(request.clone(), None)
                        .await
                        .unwrap()
                        .is_some()
                );
            }
            // Every armed expiry task owns exactly one weak table reference.
            assert_eq!(Rc::weak_count(&steering.targets), 256);
            assert_eq!(
                steering
                    .capture_target(request.clone(), None)
                    .await
                    .unwrap_err()
                    .to_string(),
                "Resource budget exhausted"
            );
            assert_eq!(Rc::weak_count(&steering.targets), 256);

            sleep(PREPARATION_TIMEOUT + Duration::from_secs(1)).await;
            assert_eq!(Rc::weak_count(&steering.targets), 0);
            assert!(
                steering
                    .capture_target(request, None)
                    .await
                    .unwrap()
                    .is_some()
            );
        })
        .await;
}
