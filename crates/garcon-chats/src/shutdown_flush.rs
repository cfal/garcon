use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutdownFlushPhase {
    JoiningMetadataClose,
    DrainingSaves,
    DrainingWrites,
    TakingWriteLock,
    WritingFinalSnapshot,
}

impl fmt::Display for ShutdownFlushPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::JoiningMetadataClose => "joining metadata close and repair",
            Self::DrainingSaves => "draining tracked saves",
            Self::DrainingWrites => "draining tracked writes",
            Self::TakingWriteLock => "taking the write lock",
            Self::WritingFinalSnapshot => "writing the final snapshot",
        })
    }
}
