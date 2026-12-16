use std::error::Error;

pub enum AgentScheduleError {
    OutcomeUnknown {
        schedule_id: String,
        cause: Box<dyn Error>,
    },
    Failed(Box<dyn Error>),
}
