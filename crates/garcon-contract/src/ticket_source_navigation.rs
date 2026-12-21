use serde::Serialize;

use crate::tickets::TicketSource;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum TicketSourceResolution {
    Found { target: TicketSource },
    TranscriptReloaded { chat_id: String },
    OutcomeUnavailable { chat_id: String },
}
