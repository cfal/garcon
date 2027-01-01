use std::collections::HashSet;

use super::*;

const MANAGEMENT_SECTIONS: [&str; 4] = [
    "Schedule management:",
    "Executor management:",
    "Browser management:",
    "Ticket management:",
];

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

fn option_tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| !character.is_ascii_alphanumeric() && character != '-')
        .filter(|token| {
            let name = token.trim_start_matches('-');
            (1..=2).contains(&(token.len() - name.len()))
                && name.starts_with(|character: char| character.is_ascii_alphabetic())
        })
}

fn option_row_flags(line: &str) -> Option<String> {
    let row = line.strip_prefix("  ")?;
    row.starts_with('-').then(|| {
        row.split_whitespace()
            .take_while(|token| token.starts_with('-') || token.starts_with('<'))
            .collect::<Vec<_>>()
            .join(" ")
    })
}

fn is_synopsis(line: &str) -> bool {
    line.trim_start()
        .starts_with(|character: char| character.is_ascii_lowercase() || character == '[')
}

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

#[test]
fn start_preambles_preserve_group_order_and_distinguish_defaults_from_empty() {
    let id = "11111111-1111-4111-8111-111111111111";
    let member = "22222222-2222-4222-8222-222222222222:member_2";
    for runtime in ["controller", "executor"] {
        for verb in ["start", "start-async"] {
            let parse = |options: &[&str]| {
                let mut argv = vec![
                    "--config-dir",
                    "/synthetic/config",
                    "--runtime",
                    runtime,
                    verb,
                    "--agent",
                    "codex",
                    "--model",
                    "gpt",
                ];
                argv.extend_from_slice(options);
                argv.push("Review");
                parse_cli_args(
                    &argv,
                    &ConfigDirectoryEnvironment::default(),
                    None,
                    "/synthetic/work",
                )
                .map(|parsed| {
                    let Command::Start {
                        invocation,
                        asynchronous,
                        ..
                    } = parsed.command
                    else {
                        panic!("expected a start")
                    };
                    assert_eq!(asynchronous, verb == "start-async");
                    invocation.ordered_preamble_ids
                })
            };
            assert_eq!(parse(&[]).unwrap(), None);
            assert_eq!(parse(&["--no-preamble"]).unwrap(), Some(vec![]));
            assert_eq!(
                parse(&["--preamble", "Amp:oracle"]).unwrap(),
                Some(vec!["Amp:oracle".into()])
            );
            assert!(parse(&["--preamble", "Amp:oracle", "--preamble", "amp"]).is_err());
            assert_eq!(
                parse(&["--preamble", member, "--preamble", id]).unwrap(),
                Some(vec![member.to_owned(), id.to_owned()])
            );
            for invalid in [":default", ":Bad", ":", ":a:b"] {
                assert!(parse(&["--preamble", &format!("{id}{invalid}")]).is_err());
            }
            for first in [id.to_owned(), format!("{id}:other")] {
                assert!(
                    parse(&["--preamble", &first, "--preamble", &format!("{id}:member")]).is_err()
                );
            }
            assert!(parse(&["--no-preamble", "--preamble", member]).is_err());
        }
    }
}

#[test]
fn resume_rejects_preamble_overrides() {
    for verb in ["resume", "resume-async"] {
        for options in [
            vec!["--no-preamble"],
            vec!["--preamble", "11111111-1111-4111-8111-111111111111:member"],
        ] {
            let mut argv = vec![
                "--config-dir",
                "/synthetic/config",
                verb,
                "1700000000000001",
                "Continue",
            ];
            argv.extend(options);
            assert!(
                parse_cli_args(
                    &argv,
                    &ConfigDirectoryEnvironment::default(),
                    None,
                    "/synthetic/work"
                )
                .is_err()
            );
        }
    }
}

#[test]
fn show_resolves_its_folder_like_start_and_takes_a_chat_or_a_folder() {
    let parse = |extra: &[&str]| {
        parse_cli_args(
            &[&["show", "review"], extra].concat(),
            &ConfigDirectoryEnvironment::default(),
            None,
            "/synthetic/work",
        )
    };
    let Command::Show(show) = parse(&["--cwd", "site"]).unwrap().command else {
        panic!("expected show")
    };
    assert_eq!(
        show.cwd,
        Some(native::resolve("/synthetic/work", &["site"]))
    );
    assert!(parse(&["--chat", "1700000000000001", "--cwd", "."]).is_err());
}
