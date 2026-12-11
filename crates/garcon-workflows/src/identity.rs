use std::fmt::Write;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OperationKey {
    pub branch_path: Vec<String>,
    pub sequence: u32,
}

impl OperationKey {
    pub fn local_id(&self) -> String {
        let mut id = String::new();
        for segment in &self.branch_path {
            id.push_str(segment);
            id.push('/');
        }
        let _ = write!(id, "{}", self.sequence);
        id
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
    pub fn qualify(&self, local_id: &str) -> String {
        match self {
            Domain::Simulation => format!("sim/{local_id}"),
            Domain::Live { run_id, .. } => format!("run/{}/{local_id}", escape(run_id)),
        }
    }

    pub fn operation_id(&self, key: &OperationKey) -> String {
        self.qualify(&key.local_id())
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

pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}
