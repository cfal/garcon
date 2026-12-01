use garcon_base::panic_containment::test_fault;

use super::*;

const MIB: usize = 1024 * 1024;

#[test]
fn a_panic_on_the_inline_path_yields_no_projection_and_the_next_call_projects() {
    let source = r#"const r = await tools.exec_command({ cmd: "pwd" });"#;
    let results = thread::Builder::new()
        .stack_size(256 * MIB)
        .spawn(move || {
            assert!(
                stacker::remaining_stack().unwrap() >= stack_bytes(source, INLINE_STACK_FACTOR)
            );
            let _fault = test_fault::arm_once(PROJECTION_SITE);
            let planted = project_codex_code_mode_commands(source);
            (planted, project_codex_code_mode_commands(source))
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(results.0, None);
    assert_eq!(
        results.1.map(|projection| projection.commands),
        Some(vec!["pwd".to_owned()])
    );
}

#[test]
fn a_panic_on_the_projection_thread_yields_no_projection() {
    let projected = on_projection_thread(MIB, || -> Option<CodexCodeModeCommandProjection> {
        panic!("planted Code Mode projection panic")
    });
    assert!(
        matches!(&projected, Ok(Err(report)) if report.message == "planted Code Mode projection panic")
    );
    assert_eq!(settle(projected), None);
}

#[test]
fn a_projection_thread_that_cannot_start_yields_no_projection() {
    let projected = on_projection_thread(1 << 62, || {
        Some(CodexCodeModeCommandProjection {
            commands: vec!["unreachable".to_owned()],
        })
    });
    assert!(projected.is_err());
    assert_eq!(settle(projected), None);
}

#[test]
fn a_panicking_failure_log_does_not_unwind() {
    let _fault = test_fault::arm_once(LOG_SITE);
    let projected = on_projection_thread(MIB, || -> Option<CodexCodeModeCommandProjection> {
        panic!("planted Code Mode projection panic")
    });
    assert_eq!(settle(projected), None);
}
