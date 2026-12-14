use proptest::prelude::*;

use crate::code_mode_command_parser::project_codex_code_mode_commands;

fn commands() -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec(".{1,24}", 1..9).prop_map(|mut commands| {
        commands.insert(0, "first \" \\ \u{10400}".to_owned());
        commands.push(commands[1].clone());
        commands.push("last".to_owned());
        commands
    })
}

fn batch(commands: &[String], ambiguous: Option<usize>) -> String {
    let calls = commands
        .iter()
        .enumerate()
        .map(|(index, command)| {
            let literal = serde_json::to_string(command).unwrap();
            let duplicate = if ambiguous == Some(index) {
                r#",cmd:"replacement command longer than any input""#
            } else {
                ""
            };
            format!("tools.exec_command({{cmd:{literal}{duplicate}}})")
        })
        .collect::<Vec<_>>();
    format!("const results = await Promise.all([{}]);", calls.join(","))
}

proptest! {
    #[test]
    fn literal_batches_preserve_order_and_duplicates(input in commands()) {
        let source = batch(&input, None);
        let projection = project_codex_code_mode_commands(&source);
        prop_assert_eq!(projection.map(|p| p.commands), Some(input));
    }

    #[test]
    fn ambiguous_command_rejects_the_batch(
        input in commands(),
        position in any::<prop::sample::Index>(),
    ) {
        let source = batch(&input, Some(position.index(input.len())));
        prop_assert_eq!(project_codex_code_mode_commands(&source), None);
    }
}

#[test]
fn literal_batch_limit_is_inclusive() {
    let mut input = vec!["x".to_owned(); 64];
    let source = batch(&input, None);
    let projection = project_codex_code_mode_commands(&source);
    assert_eq!(projection.map(|p| p.commands), Some(input.clone()));

    input.push("y".to_owned());
    let source = batch(&input, None);
    assert_eq!(project_codex_code_mode_commands(&source), None);
}
