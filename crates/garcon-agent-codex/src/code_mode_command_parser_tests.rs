use garcon_base::panic_containment::test_fault;

use super::*;

const MIB: usize = 1024 * 1024;
const EXEC: &str = r#"const r=await tools.exec_command({cmd:"x"});"#;
type Shape = Box<dyn Fn(usize) -> String + Send + Sync>;
// The frames between a test's own stack query and the projection's.
const CALL_ALLOWANCE: usize = 64 * 1024;

fn nested(
    prefix: &str,
    open: &str,
    leaf: &str,
    close: &str,
    suffix: &str,
) -> impl Fn(usize) -> String + Send + Sync + use<> {
    let (prefix, open, leaf, close, suffix) = (
        prefix.to_owned(),
        open.to_owned(),
        leaf.to_owned(),
        close.to_owned(),
        suffix.to_owned(),
    );
    move |depth| {
        format!(
            "{prefix}{}{leaf}{}{suffix}",
            open.repeat(depth),
            close.repeat(depth)
        )
    }
}

/// The deepest source of a shape whose inline need, from the projection's own
/// sizing, still fits this thread's remaining stack, if its prefix fits at all.
fn deepest_inline(shape: &impl Fn(usize) -> String) -> Option<String> {
    let remaining = stacker::remaining_stack().unwrap() - CALL_ALLOWANCE;
    let fits = |depth| stack_bytes(&shape(depth), INLINE_STACK_FACTOR) <= remaining;
    if !fits(0) {
        return None;
    }
    let (mut low, mut high) = (0, MAX_SOURCE_BYTES);
    while low + 1 < high {
        let middle = (low + high) / 2;
        if fits(middle) {
            low = middle
        } else {
            high = middle
        }
    }
    let source = shape(low);
    assert!(fits_inline(&source) && !fits(low + 1));
    Some(source)
}

#[test]
fn recursive_shapes_just_below_the_inline_cutoff_run_inline_on_every_caller_stack() {
    let x = Some(vec!["x".to_owned()]);
    let shapes: [(Shape, Option<Vec<String>>); 6] = [
        (
            Box::new(nested(&format!("{EXEC}text("), "!", "1", "", ");")),
            x.clone(),
        ),
        (Box::new(nested(EXEC, "{", "", "}", "")), x.clone()),
        (
            Box::new(nested(&format!("{EXEC}text("), "`${", "1", "}`", ");")),
            x.clone(),
        ),
        (
            Box::new(nested(&format!("{EXEC}text("), "1?", "0", ":0", ");")),
            x,
        ),
        (Box::new(nested("", "(", "", "", "")), None),
        (Box::new(nested("const ", "[", "", "", "")), None),
    ];
    let shapes = std::sync::Arc::new(shapes);
    for stack in [8 * MIB, 2 * MIB, MIB] {
        let shapes = shapes.clone();
        thread::Builder::new()
            .stack_size(stack)
            .spawn(move || {
                for (shape, expected) in shapes.iter() {
                    let Some(source) = deepest_inline(shape) else {
                        continue;
                    };
                    let projected = project_codex_code_mode_commands(&source)
                        .map(|projection| projection.commands);
                    assert_eq!(
                        &projected,
                        expected,
                        "{} bytes on {stack} bytes",
                        source.len()
                    );
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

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
