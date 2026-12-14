use garcon_contract::workflows::identity::{self, escape};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OperationKey {
    pub branch_path: Vec<String>,
    pub sequence: u32,
}

impl OperationKey {
    pub fn local_id(&self) -> String {
        identity::local_id(&self.branch_path, self.sequence)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IntentDigest(pub String);

impl IntentDigest {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Domain {
    Simulation,
    Live {
        run_id: String,
        launch_digest: String,
    },
}

impl Domain {
    pub fn operation_id(&self, key: &OperationKey) -> String {
        match self {
            Domain::Simulation => format!("sim/{}", key.local_id()),
            Domain::Live { run_id, .. } => {
                identity::operation_id(run_id, &key.branch_path, key.sequence)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CheckpointOrigin {
    Simulated,
    Live { run_id: String, reference: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Checkpoint {
    pub operation: OperationKey,
    pub action_id: String,
    pub attempt: u32,
    pub origin: CheckpointOrigin,
}

impl Checkpoint {
    pub(crate) fn belongs_to(&self, domain: &Domain) -> bool {
        match (&self.origin, domain) {
            (CheckpointOrigin::Simulated, Domain::Simulation) => true,
            (
                CheckpointOrigin::Live { run_id, .. },
                Domain::Live {
                    run_id: current, ..
                },
            ) => run_id == current,
            _ => false,
        }
    }
}

pub fn parallel_segment(sequence: u32, member: &str) -> String {
    format!("{sequence}:{}", escape(member))
}

pub fn each_segment(sequence: u32, subscriber: &str, item_key: &str) -> String {
    format!("{sequence}:{}:{}", escape(subscriber), escape(item_key))
}
