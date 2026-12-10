use std::collections::HashSet;

use super::*;

const MANAGEMENT_SECTIONS: [&str; 3] = [
    "Schedule management:",
    "Executor management:",
    "Ticket management:",
];

/// The help's titled blocks: an unindented line ending in `:` and the lines
/// after it up to the next blank line. Untitled paragraphs are prose.
fn sections(help: &str) -> Vec<(&str, Vec<&str>)> {
    let mut sections = Vec::new();
    let mut lines = help.lines();
    while let Some(line) = lines.next() {
        if !line.starts_with(' ') && line.ends_with(':') {
            let body = lines.by_ref().take_while(|line| !line.is_empty()).collect();
            sections.push((line, body));
        }
    }
    sections
}

/// The option tokens in `text`, such as `--json` in `[--json]` or `-B` in `-B,`.
fn option_tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| !character.is_ascii_alphanumeric() && character != '-')
        .filter(|token| {
            let name = token.trim_start_matches('-');
            (1..=2).contains(&(token.len() - name.len()))
                && name.starts_with(|character: char| character.is_ascii_alphabetic())
        })
}

/// The leading flag column of an `Options:` row, without its description.
fn option_row_flags(line: &str) -> Option<String> {
    let row = line.strip_prefix("  ")?;
    row.starts_with('-').then(|| {
        row.split_whitespace()
            .take_while(|token| token.starts_with('-') || token.starts_with('<'))
            .collect::<Vec<_>>()
            .join(" ")
    })
}

/// Whether a management line is a command synopsis (`create --title <text>`,
/// or its bracketed continuation) rather than a sentence.
fn is_synopsis(line: &str) -> bool {
    line.trim_start()
        .starts_with(|character: char| character.is_ascii_lowercase() || character == '[')
}

/// The options a management sentence writes with their value syntax, as in
/// `Access flags: --allow-controller-cli true|false`.
fn options_with_values(line: &str) -> Vec<&str> {
    let tokens = line.split_whitespace().collect::<Vec<_>>();
    tokens
        .windows(2)
        .filter(|pair| {
            let value = pair[1].trim_end_matches([',', '.', ';']);
            value.starts_with('<') || value == "true|false" || value == "N"
        })
        .flat_map(|pair| option_tokens(pair[0]))
        .collect()
}

/// The options `help` declares: every option in a usage line, the flag column
/// of each `Options:` row, and in the management sections every option in a
/// command synopsis or written with its value syntax. Prose and descriptions
/// that mention an option in passing declare nothing.
fn declared_options(help: &str) -> HashSet<String> {
    let mut declared = HashSet::new();
    for (title, lines) in sections(help) {
        for line in lines {
            let options: Vec<String> = match title {
                "Usage:" => option_tokens(line).map(str::to_owned).collect(),
                "Options:" => option_row_flags(line).map_or_else(Vec::new, |flags| {
                    option_tokens(&flags).map(str::to_owned).collect()
                }),
                title if MANAGEMENT_SECTIONS.contains(&title) && is_synopsis(line) => {
                    let synopsis = line.trim_start().split("  ").next().unwrap_or_default();
                    option_tokens(synopsis).map(str::to_owned).collect()
                }
                title if MANAGEMENT_SECTIONS.contains(&title) => options_with_values(line)
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
                _ => Vec::new(),
            };
            declared.extend(options);
        }
    }
    declared
}

#[test]
fn every_option_appears_in_the_help() {
    let declared = declared_options(CLI_HELP);
    let missing = specs()
        .into_iter()
        .flat_map(|spec| {
            let short = spec.short.map(|short| format!("-{short}"));
            std::iter::once(format!("--{}", spec.name)).chain(short)
        })
        .filter(|option| !declared.contains(option))
        .collect::<Vec<_>>();
    assert!(missing.is_empty(), "help.txt does not declare {missing:?}");
}

#[test]
fn options_in_descriptions_and_prose_are_not_declarations() {
    let help = "\
Usage:
  garcon-cli [options] read <chat-id> [-B <count>] [--json]

Pass --prose-option to change nothing.

Executor management:
  wait <id> --ready [--timeout <seconds>]  Waits; see --description-option
  Access flags: --grant true|false, --other <value>.
  Gateway requests require --mentioned-option on the controller.

List resources:
  providers                 Optionally filter with --list-option

Options:
  --endpoint <id>              Endpoint ID within --provider
  -A, --after-context <count> Read entries after --anchor-option
  --context-window-size <tokens>
                               Wrapped description naming --wrapped-option
";
    let mut declared = declared_options(help).into_iter().collect::<Vec<_>>();
    declared.sort();
    assert_eq!(
        declared,
        [
            "--after-context",
            "--context-window-size",
            "--endpoint",
            "--grant",
            "--json",
            "--other",
            "--ready",
            "--timeout",
            "-A",
            "-B",
        ]
    );
}
