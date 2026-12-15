use std::process::Command;

#[test]
fn both_help_flags_print_the_same_usage_and_list_both_spellings() {
    let help = |flag: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_garcon-executor"))
            .arg(flag)
            .output()
            .unwrap();
        assert!(output.status.success(), "{flag}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let usage = help("--help");
    assert_eq!(help("-h"), usage);
    assert!(usage.contains("garcon-executor --licenses"));
    assert!(
        usage
            .lines()
            .any(|line| line == "  --help, -h                   Show this help."),
        "missing --help, -h in executor usage"
    );
}
