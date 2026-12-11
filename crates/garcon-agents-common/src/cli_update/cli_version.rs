use std::{cmp::Ordering, sync::LazyLock};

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

pub fn compare_cli_versions(left: &str, right: &str) -> Option<Ordering> {
    let a = VERSION_PARTS.captures(left)?;
    let b = VERSION_PARTS.captures(right)?;
    for index in 1..=3 {
        let order = compare_decimal(a.get(index)?.as_str(), b.get(index)?.as_str());
        if order.is_ne() {
            return Some(order);
        }
    }
    Some(
        match (
            a.get(4).map(|part| part.as_str()),
            b.get(4).map(|part| part.as_str()),
        ) {
            (left, right) if left == right => Ordering::Equal,
            (None, _) => Ordering::Greater,
            (_, None) => Ordering::Less,
            (Some(left), Some(right)) => compare_prerelease(left, right),
        },
    )
}

fn compare_decimal(left: &str, right: &str) -> Ordering {
    let left = left.trim_start_matches('0');
    let right = right.trim_start_matches('0');
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

fn is_numeric_identifier(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn compare_prerelease(left: &str, right: &str) -> Ordering {
    let mut a = left.split('.');
    let mut b = right.split('.');
    loop {
        let order = match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(a), Some(b)) => match (is_numeric_identifier(a), is_numeric_identifier(b)) {
                (true, true) => compare_decimal(a, b),
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (false, false) => a.cmp(b),
            },
        };
        if order.is_ne() {
            return order;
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

    #[test]
    fn compares_numeric_parts_exactly_beyond_the_range_of_a_double() {
        assert_eq!(
            compare_cli_versions("1.2.9007199254740993", "1.2.9007199254740992"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_cli_versions("1.0.0-rc.9007199254740993", "1.0.0-rc.9007199254740992"),
            Some(Ordering::Greater)
        );
        let huge = format!("1.{}.0", "9".repeat(400));
        assert_eq!(compare_cli_versions(&huge, &huge), Some(Ordering::Equal));
        assert_eq!(
            compare_cli_versions("1.0010.0", "1.10.0"),
            Some(Ordering::Equal)
        );
        assert_eq!(
            compare_cli_versions("1.0.0-01", "1.0.0-1"),
            Some(Ordering::Equal)
        );
    }
}
