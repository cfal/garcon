use std::cmp::Ordering::{Equal, Greater, Less};

use garcon_agents_common::cli_update::{
    bounded_command::output_lines,
    cli_version::{compare_cli_versions, is_cli_version, parse_cli_version},
    install_resolution::{homebrew_keg_from_command_path, npm_global_prefix_from_command_path},
    latest_version::{parse_homebrew_info_version, parse_npm_view_version},
};
use garcon_cases::{CaseError, replay, text, unknown};
use serde_json::json;

#[test]
fn cli_version_matches_recorded_cases() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/cli-version"),
        |name, args| {
            let first = text(name, args.first())?.expect("recorded string");
            Ok(match name {
                "parseCliVersion" => json!(parse_cli_version(first)),
                "isCliVersion" => json!(is_cli_version(first)),
                _ => return Err(CaseError::unhandled(name)),
            })
        },
    );
}

#[test]
fn compares_cli_versions() {
    for (left, right, expected) in [
        ("2.1.238", "2.1.300", Some(Less)),
        ("2.10.0", "2.9.9", Some(Greater)),
        ("0.169.0", "0.169.0", Some(Equal)),
        ("0.170.0-alpha.1", "0.170.0", Some(Less)),
        ("0.170.0-alpha.2", "0.170.0-alpha.10", Some(Less)),
        ("0.170.0-beta", "0.170.0-alpha.3", Some(Greater)),
        ("latest", "1.0.0", None),
        ("", "2.1.300", None),
        ("2.1.238", "", None),
        ("\u{dc}n\u{ef}c\u{f6}d\u{e9}", "2.1.300", None),
        ("2.1.238", "\u{dc}n\u{ef}c\u{f6}d\u{e9}", None),
        ("", "2.9.9", None),
        ("2.10.0", "", None),
        ("\u{65e5}\u{672c}\u{8a9e}\u{96ea}", "2.1.300", None),
        ("2.1.238", "\u{65e5}\u{672c}\u{8a9e}\u{96ea}", None),
        ("\u{dc}n\u{ef}c\u{f6}d\u{e9}", "2.9.9", None),
        ("2.10.0", "\u{dc}n\u{ef}c\u{f6}d\u{e9}", None),
        ("", "0.169.0", None),
        ("0.169.0", "", None),
        ("\u{1f600}", "2.1.300", None),
        ("2.1.238", "\u{1f600}", None),
        ("\u{65e5}\u{672c}\u{8a9e}\u{96ea}", "2.9.9", None),
        ("2.10.0", "\u{65e5}\u{672c}\u{8a9e}\u{96ea}", None),
        ("\u{dc}n\u{ef}c\u{f6}d\u{e9}", "0.169.0", None),
        ("0.169.0", "\u{dc}n\u{ef}c\u{f6}d\u{e9}", None),
        ("", "0.170.0", None),
        ("0.170.0-alpha.1", "", None),
        ("e\u{301}", "2.1.300", None),
        ("2.1.238", "e\u{301}", None),
        ("\u{1f600}", "2.9.9", None),
        ("2.10.0", "\u{1f600}", None),
        ("\u{65e5}\u{672c}\u{8a9e}\u{96ea}", "0.169.0", None),
        ("0.169.0", "\u{65e5}\u{672c}\u{8a9e}\u{96ea}", None),
        ("\u{dc}n\u{ef}c\u{f6}d\u{e9}", "0.170.0", None),
        ("0.170.0-alpha.1", "\u{dc}n\u{ef}c\u{f6}d\u{e9}", None),
        ("", "0.170.0-alpha.10", None),
        ("0.170.0-alpha.2", "", None),
        ("\u{131}", "2.1.300", None),
        ("2.1.238", "\u{131}", None),
        ("e\u{301}", "2.9.9", None),
        ("2.10.0", "e\u{301}", None),
        ("\u{1f600}", "0.169.0", None),
        ("0.169.0", "\u{1f600}", None),
        ("\u{65e5}\u{672c}\u{8a9e}\u{96ea}", "0.170.0", None),
        ("0.170.0-alpha.1", "\u{65e5}\u{672c}\u{8a9e}\u{96ea}", None),
        ("\u{dc}n\u{ef}c\u{f6}d\u{e9}", "0.170.0-alpha.10", None),
        ("0.170.0-alpha.2", "\u{dc}n\u{ef}c\u{f6}d\u{e9}", None),
        ("", "0.170.0-alpha.3", None),
        ("0.170.0-beta", "", None),
        ("\u{212a}", "2.1.300", None),
        ("2.1.238", "\u{212a}", None),
        ("\u{131}", "2.9.9", None),
        ("2.10.0", "\u{131}", None),
        ("e\u{301}", "0.169.0", None),
        ("0.169.0", "e\u{301}", None),
        ("\u{1f600}", "0.170.0", None),
        ("0.170.0-alpha.1", "\u{1f600}", None),
        ("\u{65e5}\u{672c}\u{8a9e}\u{96ea}", "0.170.0-alpha.10", None),
        ("0.170.0-alpha.2", "\u{65e5}\u{672c}\u{8a9e}\u{96ea}", None),
        ("\u{dc}n\u{ef}c\u{f6}d\u{e9}", "0.170.0-alpha.3", None),
        ("0.170.0-beta", "\u{dc}n\u{ef}c\u{f6}d\u{e9}", None),
        ("", "1.0.0", None),
        ("latest", "", None),
        ("\u{a0}", "2.1.300", None),
        ("2.1.238", "\u{a0}", None),
        ("\u{212a}", "2.9.9", None),
        ("2.10.0", "\u{212a}", None),
        ("1.0.0-Beta", "1.0.0-alpha", Some(Less)),
        ("1.0.0-alpha", "1.0.0-Beta", Some(Greater)),
    ] {
        assert_eq!(
            compare_cli_versions(left, right),
            expected,
            "{left:?} vs {right:?}"
        );
    }
}

#[test]
fn latest_version_matches_recorded_cases() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/latest-version"),
        |name, args| {
            let output = text(name, args.first())?.expect("recorded output string");
            Ok(match name {
                "parseNpmViewVersion" => json!(parse_npm_view_version(output)),
                "parseHomebrewInfoVersion" => {
                    let cask = unknown(name, args.get(1))?
                        .as_bool()
                        .expect("recorded cask flag");
                    json!(parse_homebrew_info_version(output, cask))
                }
                _ => return Err(CaseError::unhandled(name)),
            })
        },
    );
}

#[test]
fn install_resolution_matches_recorded_cases() {
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/cli-install-resolution"
        ),
        |name, args| {
            let path = text(name, args.first())?.expect("recorded path");
            Ok(match name {
                "npmGlobalPrefixFromCommandPath" => {
                    let package = text(name, args.get(1))?.expect("recorded package name");
                    json!(npm_global_prefix_from_command_path(path, package))
                }
                "homebrewKegFromCommandPath" => json!(homebrew_keg_from_command_path(path)),
                _ => return Err(CaseError::unhandled(name)),
            })
        },
    );
}

#[test]
fn normalizes_cli_redraws_whitespace_and_terminal_sequences() {
    for (output, expected) in [
        ("a\r\n\u{1b}[1G b  c \n\n", &["a", "b c"][..]),
        (
            "one\r\u{1b}[32mtwo\u{1b}[0m\nthree",
            &["one", "two", "three"][..],
        ),
        (
            "one\u{1b}[999Dtwo\u{1b}[000Gthree",
            &["one", "two", "three"][..],
        ),
        ("a\u{a0}\u{85}\u{2028}b   c\u{b}\t", &["a \u{85} b c"][..]),
        (
            "\u{1b}]0;synthetic\u{7}first\u{1b}[2J\u{9b}31msecond\u{1b}[0m",
            &["firstsecond"][..],
        ),
        (
            "\u{1b}]8;;https://example.test\u{1b}\\link\u{1b}]8;;\u{1b}\\",
            &["link"][..],
        ),
    ] {
        assert_eq!(output_lines(output), expected, "{output:?}");
    }
}
