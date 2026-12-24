use std::collections::HashSet;

use garcon_contract::scheduled_prompts::{
    CreateScheduledPromptResponse, ScheduledPromptsMutationResponse, ScheduledPromptsSnapshot,
    normalize_create_scheduled_prompt_response, normalize_scheduled_prompts_snapshot,
};
use garcon_contract::strict_json;
use serde::{Deserialize, de::IgnoredAny};
use serde_json::Value;

use crate::errors::{CliError, CliErrorPhase, CliExitCode};

fn invalid_schedule_response() -> CliError {
    CliError::new(
        CliErrorPhase::Schedules,
        "invalid scheduled prompts response",
        CliExitCode::ConnectionFailure,
    )
}

#[derive(Deserialize)]
struct PromptFields {
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotFields {
    revision: u64,
    prompts: Vec<PromptFields>,
    run_log: Vec<IgnoredAny>,
}

impl SnapshotFields {
    fn validate(&self, snapshot: &ScheduledPromptsSnapshot) -> Result<(), CliError> {
        let mut ids = HashSet::new();
        if self.revision != snapshot.revision
            || self.run_log.len() != snapshot.run_log.len()
            || self.prompts.len() != snapshot.prompts.len()
            || !self
                .prompts
                .iter()
                .zip(&snapshot.prompts)
                .all(|(raw, entry)| raw.enabled == entry.enabled && ids.insert(entry.id.as_str()))
        {
            return Err(invalid_schedule_response());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct MutationFields {
    success: bool,
    snapshot: SnapshotFields,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreationFields {
    success: bool,
    scheduled_prompt: PromptFields,
    snapshot: SnapshotFields,
}

pub(crate) fn schedule_snapshot(value: &Value) -> Result<ScheduledPromptsSnapshot, CliError> {
    let fields: SnapshotFields =
        strict_json::decode(value).map_err(|_| invalid_schedule_response())?;
    let snapshot =
        normalize_scheduled_prompts_snapshot(value).ok_or_else(invalid_schedule_response)?;
    fields.validate(&snapshot)?;
    Ok(snapshot)
}

pub(crate) fn schedule_mutation(
    value: &Value,
) -> Result<ScheduledPromptsMutationResponse, CliError> {
    let fields: MutationFields =
        strict_json::decode(value).map_err(|_| invalid_schedule_response())?;
    if !fields.success {
        return Err(invalid_schedule_response());
    }
    let snapshot = normalize_scheduled_prompts_snapshot(&value["snapshot"])
        .ok_or_else(invalid_schedule_response)?;
    fields.snapshot.validate(&snapshot)?;
    Ok(ScheduledPromptsMutationResponse {
        success: true,
        snapshot,
    })
}

pub(crate) fn schedule_creation(value: &Value) -> Result<CreateScheduledPromptResponse, CliError> {
    let fields: CreationFields =
        strict_json::decode(value).map_err(|_| invalid_schedule_response())?;
    if !fields.success {
        return Err(invalid_schedule_response());
    }
    let created =
        normalize_create_scheduled_prompt_response(value).ok_or_else(invalid_schedule_response)?;
    if fields.scheduled_prompt.enabled != created.scheduled_prompt.enabled {
        return Err(invalid_schedule_response());
    }
    fields.snapshot.validate(&created.snapshot)?;
    Ok(created)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn creation() -> Value {
        let at = "2026-01-01T00:00:00.000Z";
        let prompt = json!({
            "id":"synthetic", "prompt":"Synthetic prompt", "enabled":true,
            "schedule":{"type":"once","nextRunAt":at},
            "target":{"type":"existing-chat","chatId":"1785337200123400","busyBehavior":"queue"},
            "createdAt":at,"updatedAt":at
        });
        json!({"success":true, "scheduledPrompt":prompt,
            "snapshot":{"revision":1.0,"prompts":[prompt],"runLog":[]}})
    }

    #[test]
    fn workflow_schedule_snapshots_preserve_optional_launch_limits() {
        let mut snapshot = creation()["snapshot"].take();
        snapshot["prompts"][0]["target"] = json!({
            "type":"published-workflow","definitionId":"synthetic","revision":1,
            "target":{"executorId":"local","agentId":"shell","projectPath":"/synthetic"},
            "inputs":{},"remainingFirings":1
        });
        for budget in [json!({}), json!({"maxLaunches":21})] {
            snapshot["prompts"][0]["target"]["budget"] = budget.clone();
            let response =
                crate::client::response_value(&snapshot.to_string(), CliErrorPhase::Schedules)
                    .unwrap();
            let parsed = schedule_snapshot(&response).unwrap();
            assert_eq!(json!(parsed)["prompts"][0]["target"]["budget"], budget);
        }
        for limit in [0, -1] {
            snapshot["prompts"][0]["target"]["budget"] = json!({"maxLaunches":limit});
            assert!(schedule_snapshot(&snapshot).is_err());
        }
    }

    #[test]
    fn schedule_replies_require_success_and_safe_revisions() {
        let mut reply = creation();
        assert_eq!(schedule_creation(&reply).unwrap().snapshot.revision, 1);
        reply.as_object_mut().unwrap().remove("success");
        assert!(schedule_creation(&reply).is_err());
        for success in [json!(false), json!(1), Value::Null] {
            reply["success"] = success;
            assert!(schedule_creation(&reply).is_err());
        }
        reply["success"] = json!(true);
        reply["snapshot"]
            .as_object_mut()
            .unwrap()
            .remove("revision");
        assert!(schedule_creation(&reply).is_err());
        for revision in [
            json!(-1),
            json!(0.5),
            json!(9007199254740992_u64),
            json!("1"),
        ] {
            reply["snapshot"]["revision"] = revision;
            assert!(schedule_snapshot(&reply["snapshot"]).is_err());
            assert!(schedule_mutation(&reply).is_err());
            assert!(schedule_creation(&reply).is_err());
        }
    }

    #[test]
    fn schedule_replies_require_explicit_enablement_and_unique_prompt_ids() {
        let mut reply = creation();
        assert!(schedule_creation(&reply).is_ok());
        reply["scheduledPrompt"]
            .as_object_mut()
            .unwrap()
            .remove("enabled");
        assert!(
            schedule_creation(&reply).is_err(),
            "implicit creation enablement"
        );
        let prompt = reply["snapshot"]["prompts"][0].clone();
        reply["snapshot"]["prompts"] = json!([prompt, prompt]);
        assert!(schedule_mutation(&reply).is_err(), "duplicate prompt");
        reply["snapshot"]["prompts"] = json!([reply["scheduledPrompt"]]);
        assert!(
            schedule_snapshot(&reply["snapshot"]).is_err(),
            "implicit prompt enablement"
        );
    }

    #[test]
    fn schedule_replies_reject_filtered_log_rows_and_failed_mutations() {
        let mut reply = creation();
        assert!(schedule_mutation(&reply).is_ok());
        reply["success"] = json!(false);
        assert!(schedule_mutation(&reply).is_err(), "failed mutation");
        reply["success"] = json!(true);
        reply["snapshot"]["runLog"] = json!([null]);
        assert!(schedule_creation(&reply).is_err(), "filtered log");
        assert!(schedule_mutation(&reply).is_err());
        assert!(schedule_snapshot(&reply["snapshot"]).is_err());
    }
}
