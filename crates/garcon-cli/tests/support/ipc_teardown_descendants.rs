use std::{collections::BTreeMap, io};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    pub pid: u32,
    pub created: u64,
}

pub(super) struct Parent {
    pub id: Identity,
    pub exited: Option<u64>,
}

pub(super) struct ProcessRecord {
    pub id: Identity,
    pub parent_pid: u32,
    pub image: String,
}

pub(super) struct Descendant<'a> {
    pub process: &'a ProcessRecord,
    pub parent: Identity,
}

impl Descendant<'_> {
    pub(crate) fn survivor_error(&self) -> io::Error {
        io::Error::other(format!(
            "fixture child {:?} (pid {}, creation FILETIME {}) survived forced teardown; parent pid {}, creation FILETIME {}",
            self.process.image,
            self.process.id.pid,
            self.process.id.created,
            self.parent.pid,
            self.parent.created,
        ))
    }
}

pub(super) fn descendants<'a>(
    anchors: impl IntoIterator<Item = Parent>,
    snapshot: &'a BTreeMap<u32, ProcessRecord>,
) -> Vec<Descendant<'a>> {
    let mut owned: BTreeMap<_, _> = anchors.into_iter().map(|p| (p.id.pid, p)).collect();
    let mut found = Vec::new();
    loop {
        let before = found.len();
        for process in snapshot.values() {
            let Some(parent) = owned.get(&process.parent_pid) else {
                continue;
            };
            if owned.contains_key(&process.id.pid)
                || snapshot
                    .get(&parent.id.pid)
                    .is_some_and(|current| current.id != parent.id)
                || process.id.created < parent.id.created
                || parent.exited.is_some_and(|exit| process.id.created > exit)
            {
                continue;
            }
            found.push(Descendant {
                process,
                parent: parent.id,
            });
            owned.insert(
                process.id.pid,
                Parent {
                    id: process.id,
                    exited: None,
                },
            );
        }
        if found.len() == before {
            return found;
        }
    }
}
