use std::cell::Cell;

use garcon_contract::{
    garcon_schedule::parse_garcon_schedule_action,
    scheduled_prompts::{ScheduleForChatFirstRun, ScheduledPromptBusyBehavior},
};
use serde_json::json;

use super::*;

fn request(body: &str) -> ScriptSchedule {
    ScriptSchedule {
        first_run: ScheduleForChatFirstRun::AfterInterval,
        interval_minutes: Some(5),
        end_at: Some("2031-01-01T00:00:00.000Z".into()),
        busy: ScheduledPromptBusyBehavior::Skip,
        body: body.to_owned(),
    }
}

#[tokio::test]
async fn schedules_only_the_origin_and_wraps_the_body_as_literal_content() {
    let admitted = Cell::new(false);
    let body = "<garcon-script>return false</garcon-script>\nA & B";
    let result = schedule(
        "1700000000000001",
        request(body),
        || {
            admitted.set(true);
            Ok(())
        },
        async |params, admit| {
            assert_eq!(params.chat_id, "1700000000000001");
            assert_eq!(params.first_run, ScheduleForChatFirstRun::AfterInterval);
            assert_eq!(params.busy_behavior, ScheduledPromptBusyBehavior::Skip);
            assert_eq!(params.interval_minutes, Some(5));
            assert_eq!(
                parse_garcon_schedule_action(&params.prompt).unwrap().body,
                body
            );
            assert!(!admitted.get());
            admit().unwrap();
            Ok(serde_json::from_value(json!({
                "id":"00000000-0000-4000-8000-000000000001",
                "enabled":true,
                "schedule":{
                    "type":"recurring","nextRunAt":"2030-01-01T00:05:00.000Z",
                    "intervalMinutes":5,"endAt":"2031-01-01T00:00:00.000Z"
                },
                "target":{"type":"existing-chat","chatId":params.chat_id,"busyBehavior":"skip"},
                "prompt":params.prompt,
                "createdAt":"2030-01-01T00:00:00.000Z","updatedAt":"2030-01-01T00:00:00.000Z"
            }))
            .unwrap())
        },
    )
    .await;
    let Ok(result) = result else {
        panic!("expected a successful schedule receipt")
    };
    assert!(admitted.get());
    assert_eq!(result.schedule_id, "00000000-0000-4000-8000-000000000001");
    assert_eq!(result.next_run_at, "2030-01-01T00:05:00.000Z");
    assert_eq!(result.busy, ScheduledPromptBusyBehavior::Skip);
    assert_eq!(result.interval_minutes, Some(5));
}

#[tokio::test]
async fn preserves_the_known_id_when_schedule_creation_may_have_committed() {
    let result = schedule(
        "1700000000000001",
        request(""),
        || Ok(()),
        async |params, admit| {
            assert_eq!(params.prompt, "<garcon-schedule-action />");
            admit().unwrap();
            Err(AgentScheduleError::OutcomeUnknown {
                schedule_id: "00000000-0000-4000-8000-000000000002".into(),
                cause: "Synthetic failure after commit".into(),
            })
        },
    )
    .await;
    assert!(
        matches!(result, Err(AgentScheduleError::OutcomeUnknown { schedule_id, .. })
        if schedule_id == "00000000-0000-4000-8000-000000000002")
    );
}
