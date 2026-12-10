use std::rc::Rc;

use garcon_agents_common::native_session::{
    jsonl_activity::{
        InvalidNativeActivityTail, JsonlNativeActivityProbe, JsonlNativeActivityProbeOptions,
        create_jsonl_native_activity_probe,
    },
    path_native_session::PathNativeSessionCodec,
};

use crate::history_loader::factory_stored_event_activity_timestamp;

pub fn create_factory_native_activity_probe(
    native_sessions: Rc<PathNativeSessionCodec>,
) -> Result<JsonlNativeActivityProbe, InvalidNativeActivityTail> {
    create_jsonl_native_activity_probe(JsonlNativeActivityProbeOptions {
        native_sessions,
        activity_timestamp: Rc::new(|value| factory_stored_event_activity_timestamp(value)),
        max_tail_bytes: None,
    })
}
