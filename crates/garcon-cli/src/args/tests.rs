use super::*;

/// Whether `help` names `token` as a whole word rather than inside a longer option.
fn mentions(help: &str, token: &str) -> bool {
    let word = |character: char| character.is_ascii_alphanumeric() || character == '-';
    help.match_indices(token).any(|(start, _)| {
        !help[..start].ends_with(word) && !help[start + token.len()..].starts_with(word)
    })
}

#[test]
fn every_option_appears_in_the_help() {
    let missing = specs()
        .into_iter()
        .flat_map(|spec| {
            let short = spec.short.map(|short| format!("-{short}"));
            std::iter::once(format!("--{}", spec.name)).chain(short)
        })
        .filter(|option| !mentions(CLI_HELP, option))
        .collect::<Vec<_>>();
    assert!(missing.is_empty(), "help.txt omits {missing:?}");
}

#[test]
fn help_mentions_match_whole_options_only() {
    assert!(mentions("  --limit <count>", "--limit"));
    assert!(mentions("[-B <count>]", "-B"));
    assert!(!mentions("  --comment-limit <n>", "--limit"));
    assert!(!mentions("  --comment-limit <n>", "--comment"));
    assert!(!mentions("  --before-context", "--before"));
}
