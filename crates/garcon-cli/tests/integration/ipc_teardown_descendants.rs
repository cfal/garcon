#[path = "../support/ipc_teardown_descendants.rs"]
mod decision;

use decision::{Identity, Parent, ProcessRecord, descendants};
use std::collections::BTreeMap;

fn row(pid: u32, parent_pid: u32, created: u64, image: &str) -> (u32, ProcessRecord) {
    (
        pid,
        ProcessRecord {
            id: Identity { pid, created },
            parent_pid,
            image: image.into(),
        },
    )
}

#[test]
fn reports_a_late_survivor_of_an_exited_parent_and_tracks_its_children() {
    let parent = Identity {
        pid: 20,
        created: 100,
    };
    let snapshot = BTreeMap::from([
        row(11, 21, 180, "grandchild.exe"),
        row(21, parent.pid, 150, "fixture-child.exe"),
    ]);
    let found = descendants(
        [Parent {
            id: parent,
            exited: Some(160),
        }],
        &snapshot,
    );
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].parent, parent);
    assert_eq!(found[1].parent, found[0].process.id);
    assert_eq!(
        found[0].survivor_error().to_string(),
        "fixture child \"fixture-child.exe\" (pid 21, creation FILETIME 150) survived forced teardown; parent pid 20, creation FILETIME 100"
    );
}

#[test]
fn accepts_children_at_both_parent_lifetime_bounds() {
    let parent = Identity {
        pid: 20,
        created: 100,
    };
    let exit = 160;
    let snapshot = BTreeMap::from([
        row(21, parent.pid, parent.created, "fixture-child.exe"),
        row(22, parent.pid, exit, "fixture-child.exe"),
    ]);

    let found = descendants(
        [Parent {
            id: parent,
            exited: Some(exit),
        }],
        &snapshot,
    );
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|child| child.parent == parent));
}

#[test]
fn rejects_an_unrelated_child_older_than_its_apparent_parent() {
    let parent = Identity {
        pid: 20,
        created: 100,
    };
    let snapshot = BTreeMap::from([
        row(parent.pid, 1, 100, "fixture.exe"),
        row(21, parent.pid, 99, "toolchain-helper.exe"),
        row(22, 21, 101, "helper-child.exe"),
    ]);
    assert!(
        descendants(
            [Parent {
                id: parent,
                exited: None,
            }],
            &snapshot,
        )
        .is_empty()
    );
}

#[test]
fn rejects_children_of_a_replacement_parent_even_if_it_has_already_exited() {
    let parent = Identity {
        pid: 20,
        created: 100,
    };
    let reused = BTreeMap::from([
        row(parent.pid, 1, 140, "replacement.exe"),
        row(21, parent.pid, 150, "replacement-child.exe"),
    ]);
    // The replacement's identity, not just the lifetime cutoff, rejects this edge.
    assert!(
        descendants(
            [Parent {
                id: parent,
                exited: None,
            }],
            &reused,
        )
        .is_empty()
    );
    let vanished = BTreeMap::from([row(21, parent.pid, 150, "replacement-child.exe")]);
    assert!(
        descendants(
            [Parent {
                id: parent,
                exited: Some(130),
            }],
            &vanished,
        )
        .is_empty()
    );
}
