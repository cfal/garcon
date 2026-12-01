// Deep-input regression tests from the test warden's independent robustness check at fce0b96f3.
// Each case runs on a thread with an explicit stack size, so a stack overflow aborts only that
// test's process and names the case. Declare at the end of garcon-agent-codex/src/code_mode_command_parser.rs:
//     #[cfg(test)]
//     #[path = "code_mode_command_parser_deep_input_tests.rs"]
//     mod deep_input_tests;
use super::*;

// Model-supplied Code Mode source of at most MAX_SOURCE_BYTES. At fce0b96f3 the deep cases abort the
// process with a stack overflow; the original's acorn parse throws a catchable RangeError and the
// projection returns null. Every case below is not a command, so the projection must return None.
fn project_on(stack: usize, source: String) {
    assert!(source.len() <= MAX_SOURCE_BYTES);
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(move || assert_eq!(project_codex_code_mode_commands(&source), None))
        .unwrap()
        .join()
        .unwrap();
}

fn nested(depth: usize, open: &str, leaf: &str, close: &str) -> String {
    format!("{}{}{}", open.repeat(depth), leaf, close.repeat(depth))
}

fn max_depth(open: &str, leaf: &str, close: &str) -> usize {
    (MAX_SOURCE_BYTES - 1 - leaf.len()) / (open.len() + close.len())
}

macro_rules! deep_source_cases {
    ($($name:ident: $source:expr;)*) => {
        mod on_an_8_mib_stack {
            use super::*;
            $(#[test] fn $name() { project_on(8 << 20, $source); })*
        }
        mod on_a_2_mib_stack {
            use super::*;
            $(#[test] fn $name() { project_on(2 << 20, $source); })*
        }
        // The Windows MSVC main thread, which runs the controller and worker
        // runtimes, reserves 1 MiB.
        mod on_a_1_mib_stack {
            use super::*;
            $(#[test] fn $name() { project_on(1 << 20, $source); })*
        }
    };
}

deep_source_cases! {
    parens_1000: nested(1_000, "(", "0", ")");
    parens_4000: nested(4_000, "(", "0", ")");
    parens_max: nested(max_depth("(", "0", ")"), "(", "0", ")");
    arrays_max: nested(max_depth("[", "0", "]"), "[", "0", "]");
    not_chain_max: format!("{}1", "!".repeat(MAX_SOURCE_BYTES - 2));
    blocks_max: nested(max_depth("{", "", "}"), "{", "", "}");
    ternary_max: nested(max_depth("1?", "0", ":0"), "1?", "0", ":0");
    call_args_max: nested(max_depth("f(", "0", ")"), "f(", "0", ")");
}
