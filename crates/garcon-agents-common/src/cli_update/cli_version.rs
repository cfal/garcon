use std::{cmp::Ordering, sync::LazyLock};

use garcon_js::collation::Collation;
use regex::Regex;

static CLI_VERSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?:\A|[\s\x{FEFF}(--\x{85}])v?([0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?)",
        r"(?:[\s\x{FEFF})--\x{85}]|\z)",
    ))
    .expect("CLI version pattern")
});

static VERSION_PARTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([0-9]+)\.([0-9]+)\.([0-9]+)(?:-([0-9A-Za-z.-]+))?$")
        .expect("version parts pattern")
});

pub fn parse_cli_version(output: &str) -> Option<&str> {
    Some(CLI_VERSION.captures(output)?.get(1)?.as_str())
}

pub fn is_cli_version(value: &str) -> bool {
    VERSION_PARTS.is_match(value)
}

pub fn compare_cli_versions(left: &str, right: &str) -> Option<f64> {
    let a = VERSION_PARTS.captures(left)?;
    let b = VERSION_PARTS.captures(right)?;
    for index in 1..=3 {
        let difference =
            decimal_number(a.get(index)?.as_str()) - decimal_number(b.get(index)?.as_str());
        if difference != 0.0 {
            return Some(js_sign(difference));
        }
    }
    Some(
        match (
            a.get(4).map(|part| part.as_str()),
            b.get(4).map(|part| part.as_str()),
        ) {
            (left, right) if left == right => 0.0,
            (None, _) => 1.0,
            (_, None) => -1.0,
            (Some(left), Some(right)) => compare_prerelease(left, right),
        },
    )
}

fn decimal_number(value: &str) -> f64 {
    value.parse().unwrap_or(f64::NAN)
}

fn js_sign(value: f64) -> f64 {
    if value.is_nan() || value == 0.0 {
        value
    } else {
        value.signum()
    }
}

fn prerelease_number(value: &str) -> Option<f64> {
    (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| decimal_number(value))
}

fn compare_prerelease(left: &str, right: &str) -> f64 {
    let mut a = left.split('.');
    let mut b = right.split('.');
    loop {
        match (a.next(), b.next()) {
            (None, None) => return 0.0,
            (None, Some(_)) => return -1.0,
            (Some(_), None) => return 1.0,
            (Some(a), Some(b)) => match (prerelease_number(a), prerelease_number(b)) {
                (Some(a), Some(b)) if a != b => return js_sign(a - b),
                (Some(_), Some(_)) => {}
                (Some(_), None) => return -1.0,
                (None, Some(_)) => return 1.0,
                (None, None) => match Collation::english().compare(a, b) {
                    Ordering::Less => return -1.0,
                    Ordering::Greater => return 1.0,
                    Ordering::Equal => {}
                },
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_version_delimited_by_ecmascript_white_space_or_parentheses() {
        assert_eq!(parse_cli_version("codex-cli 0.1.2\u{FEFF}"), Some("0.1.2"));
        assert_eq!(parse_cli_version("Claude (v2.1.3)"), Some("2.1.3"));
        assert_eq!(
            parse_cli_version("tool\u{2028}1.2.3-rc.1\nmore"),
            Some("1.2.3-rc.1")
        );
        assert_eq!(parse_cli_version("x\u{85}1.2.3"), None);
        assert_eq!(parse_cli_version("1.2.3x"), None);
        assert!(!is_cli_version("1.2.\u{663}"));
    }
}
