use std::{cell::RefCell, collections::VecDeque};

use garcon_contract::scheduled_prompts::{
    SCHEDULED_PROMPT_RUN_LOG_LIMIT, ScheduledPromptRunLogEntry, ScheduledPromptRunOutcome,
};
use garcon_js::{
    clock::{InvalidTimeValue, to_iso_string},
    trim, utf16,
};
use serde::Deserialize;

const MESSAGE_LIMIT: usize = 1_000;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledPromptRunSource {
    pub scheduled_prompt_id: String,
    pub prompt_label: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledPromptRunRecord {
    pub source: Option<ScheduledPromptRunSource>,
    pub outcome: ScheduledPromptRunOutcome,
    pub chat_id: Option<String>,
    #[serde(default)]
    pub workflow_run_id: Option<String>,
    pub message: String,
}

#[derive(Default)]
pub struct ScheduledPromptRunLog {
    entries: RefCell<VecDeque<ScheduledPromptRunLogEntry>>,
}

impl ScheduledPromptRunLog {
    pub fn append(
        &self,
        record: ScheduledPromptRunRecord,
        now_ms: i64,
    ) -> Result<(), InvalidTimeValue> {
        let cleaned = record
            .message
            .split(|ch: char| trim(ch.encode_utf8(&mut [0; 4])).is_empty())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if cleaned.is_empty() {
            return Ok(());
        }
        let prefix = utf16::truncate(&cleaned, MESSAGE_LIMIT);
        let mut message = prefix.to_owned();
        if prefix.len() < cleaned.len() && utf16::len(prefix) < MESSAGE_LIMIT {
            message.push('\u{fffd}');
        }
        let (scheduled_prompt_id, prompt_label) = record.source.map_or((None, None), |source| {
            (Some(source.scheduled_prompt_id), Some(source.prompt_label))
        });
        let entry = ScheduledPromptRunLogEntry {
            at: to_iso_string(now_ms)?,
            scheduled_prompt_id,
            prompt_label,
            outcome: record.outcome,
            chat_id: record.chat_id,
            workflow_run_id: record.workflow_run_id,
            message,
        };
        let mut entries = self.entries.borrow_mut();
        if entries.len() == SCHEDULED_PROMPT_RUN_LOG_LIMIT {
            entries.pop_front();
        }
        entries.push_back(entry);
        Ok(())
    }

    pub fn list(&self) -> Vec<ScheduledPromptRunLogEntry> {
        self.entries.borrow().iter().cloned().collect()
    }
}
