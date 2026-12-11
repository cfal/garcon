use std::{
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
};

use super::*;

fn canonical(path: &Path) -> PathBuf {
    PathBuf::from(without_verbatim_prefix(&fs::canonicalize(path).unwrap()))
}

fn scope_in(root: &Path, name: &str) -> PathBuf {
    let scope = root.join(name);
    fs::create_dir(&scope).unwrap();
    canonical(&scope)
}

fn off_loop_queries(recorder: &Recorder) -> usize {
    recorder
        .sqlite_threads()
        .get("query")
        .map_or(0, |counts| counts.off_loop)
}

#[test]
fn overlapping_scopes_are_refused_and_siblings_are_not() {
    let root = tempfile::tempdir().unwrap();
    let first = scope_in(root.path(), "first");
    let registration = Recorder::install(&first);
    assert!(catch_unwind(|| Recorder::install(root.path())).is_err());
    assert!(catch_unwind(|| Recorder::install(first.join("nested"))).is_err());
    let sibling = Recorder::install(scope_in(root.path(), "sibling"));
    sqlite_entry("query", &first.join("ledger.sqlite"));
    sqlite_entry(
        "query",
        &canonical(root.path()).join("sibling/ledger.sqlite"),
    );
    assert_eq!(off_loop_queries(&registration), 1);
    assert_eq!(off_loop_queries(&sibling), 1);
}

#[test]
fn a_dropped_registration_stops_recording_and_frees_its_scope() {
    let root = tempfile::tempdir().unwrap();
    let scope = canonical(root.path());
    let registration = Recorder::install(&scope);
    let recorder = (*registration).clone();
    sqlite_entry("query", &scope.join("ledger.sqlite"));
    drop(registration);
    sqlite_entry("query", &scope.join("ledger.sqlite"));
    assert_eq!(off_loop_queries(&recorder), 1);
    let again = Recorder::install(&scope);
    sqlite_entry("query", &scope.join("ledger.sqlite"));
    assert_eq!(off_loop_queries(&again), 1);
}

#[test]
fn evidence_from_a_recorder_that_matched_nothing_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let registration = Recorder::install(root.path());
    let outside = tempfile::tempdir().unwrap();
    sqlite_entry("query", &canonical(outside.path()).join("ledger.sqlite"));
    assert!(catch_unwind(AssertUnwindSafe(|| registration.sqlite_threads())).is_err());
    assert!(catch_unwind(AssertUnwindSafe(|| registration.take_io())).is_err());
    sqlite_entry("query", &canonical(root.path()).join("ledger.sqlite"));
    assert_eq!(off_loop_queries(&registration), 1);
}

#[test]
fn scopes_match_the_stores_canonical_paths() {
    let root = tempfile::tempdir().unwrap();
    let verbatim = Recorder::install(fs::canonicalize(scope_in(root.path(), "verbatim")).unwrap());
    sqlite_entry(
        "query",
        &canonical(root.path()).join("verbatim/ledger.sqlite"),
    );
    assert_eq!(off_loop_queries(&verbatim), 1);
    let pending = Recorder::install(root.path().join("pending").join("chat"));
    sqlite_entry(
        "query",
        &canonical(root.path()).join("pending/chat/ledger.sqlite"),
    );
    assert_eq!(off_loop_queries(&pending), 1);
    assert_eq!(
        off_loop_queries(&Recorder::covering(
            root.path().join("pending/chat/ledger.sqlite")
        )),
        1
    );
}

#[cfg(unix)]
#[test]
fn a_scope_reached_through_a_symlink_matches_its_target() {
    let root = tempfile::tempdir().unwrap();
    let target = scope_in(root.path(), "target");
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let registration = Recorder::install(&link);
    sqlite_entry("query", &target.join("ledger.sqlite"));
    assert_eq!(off_loop_queries(&registration), 1);
    let held = link.join("ledger.sqlite");
    let mut hold = hold_io_for_test(IoKind::BulkStage, held).unwrap();
    let operation = std::thread::spawn({
        let path = target.join("ledger.sqlite");
        move || enter_io(IoKind::BulkStage, &path).finish(true)
    });
    futures::executor::block_on(hold.entered()).unwrap();
    hold.release();
    operation.join().unwrap();
    let receipts = registration.take_io();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].kind, IoKind::BulkStage);
}

#[test]
fn a_hold_records_the_receipt_of_the_operation_it_stops() {
    let root = tempfile::tempdir().unwrap();
    let scope = canonical(root.path());
    let registration = Recorder::install(&scope);
    let path = scope.join("ledger.sqlite");
    let mut hold = hold_io_for_test(IoKind::WarmWriter, path.clone()).unwrap();
    let operation = std::thread::spawn(move || enter_io(IoKind::WarmWriter, &path).finish(true));
    let entered = futures::executor::block_on(hold.entered()).unwrap();
    hold.release();
    operation.join().unwrap();
    let receipts = registration.take_io();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].entered_us, registration.micros(entered));
}

#[test]
fn a_loop_thread_is_marked_by_one_recorder_at_a_time() {
    let root = tempfile::tempdir().unwrap();
    let first = Recorder::install(scope_in(root.path(), "first"));
    let second = Recorder::install(scope_in(root.path(), "second"));
    let marker = first.mark_controller_loop();
    assert!(catch_unwind(AssertUnwindSafe(|| second.mark_controller_loop())).is_err());
    sqlite_entered();
    drop(marker);
    let _marker = second.mark_controller_loop();
    sqlite_entered();
    sqlite_entered();
    assert_eq!(first.loop_io().sqlite_on_loop, 1);
    assert_eq!(second.loop_io().sqlite_on_loop, 2);
}

#[test]
fn parallel_scopes_record_only_their_own_activity() {
    let root = tempfile::tempdir().unwrap();
    let scopes = [
        scope_in(root.path(), "left"),
        scope_in(root.path(), "right"),
    ];
    let registrations = scopes.each_ref().map(Recorder::install);
    let outside = canonical(root.path()).join("outside/ledger.sqlite");
    std::thread::scope(|threads| {
        for (index, scope) in scopes.iter().enumerate() {
            let outside = &outside;
            threads.spawn(move || {
                for _ in 0..=index * 10 {
                    sqlite_entry("query", &scope.join("ledger.sqlite"));
                    sqlite_entry("query", outside);
                }
            });
        }
    });
    assert_eq!(off_loop_queries(&registrations[0]), 1);
    assert_eq!(off_loop_queries(&registrations[1]), 11);
}
