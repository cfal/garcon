use std::collections::BTreeMap;

use super::crates_root;
use super::panic_sites::{crate_panic_sites, shipping_crate_roots, test_code};
use super::syntax::Source;

const THREAD_LOCALS: [(&str, &[&str]); 37] = [
    ("garcon-agent-amp", &[]),
    ("garcon-agent-antigravity", &[]),
    ("garcon-agent-claude", &[]),
    ("garcon-agent-codex", &[]),
    ("garcon-agent-cursor", &[]),
    ("garcon-agent-direct", &[]),
    ("garcon-agent-factory", &[]),
    ("garcon-agent-opencode", &[]),
    ("garcon-agent-pi", &[]),
    ("garcon-agent-shell", &[]),
    ("garcon-agents-acp", &[]),
    (
        "garcon-agents-common",
        &["cli_update/cli_update_service.rs:INSTALLER_LOCKS"],
    ),
    (
        "garcon-base",
        &[
            "event_loop.rs:SLOW_STEP_REPORTER",
            "http_error.rs:LOGGER",
            "panic_containment.rs:CONTAINED_DEPTH,CAPTURED_PANIC",
            "performance_clock.rs:TIME_ORIGIN",
            "workspace_lease.rs:MTIME_PRECISION",
        ],
    ),
    ("garcon-chats", &[]),
    ("garcon-cli", &["client_chat_id.rs:GENERATOR"]),
    ("garcon-contract", &[]),
    ("garcon-controller", &[]),
    ("garcon-eval-client", &[]),
    ("garcon-eval-protocol", &[]),
    ("garcon-execution", &[]),
    ("garcon-executor", &[]),
    ("garcon-http", &["listener.rs:ROUTE_LOGGER"]),
    ("garcon-interface", &[]),
    ("garcon-ipc", &[]),
    ("garcon-js", &[]),
    ("garcon-ledger", &["blocks.rs:DECOMPRESSOR"]),
    ("garcon-link", &[]),
    ("garcon-monty-worker", &[]),
    ("garcon-outbound", &[]),
    ("garcon-pull-request-reviews", &[]),
    ("garcon-remote-client", &[]),
    (
        "garcon-runtime",
        &[
            "files/service.rs:SAVE_LOCKS,ACTIVE_CONTENT_OPERATIONS",
            "git/repository_coordination.rs:MUTATIONS",
            "git/runtime.rs:PROCESS",
        ],
    ),
    ("garcon-script", &[]),
    ("garcon-search", &[]),
    ("garcon-stores", &[]),
    ("garcon-tls", &[]),
    ("garcon-workflows", &[]),
];

fn thread_locals(path: &str, text: &str) -> Vec<String> {
    let mut owners = Vec::new();
    if !text.contains("thread_local") {
        return owners;
    }
    let source = Source::parse(path, text);
    for mac in source.production().macros_named("thread_local") {
        let mut tokens = mac.tokens.clone();
        if !matches!(tokens.clone().into_iter().last(), Some(proc_macro2::TokenTree::Punct(p)) if p.as_char() == ';')
        {
            tokens.extend(";".parse::<proc_macro2::TokenStream>().unwrap());
        }
        let body = syn::parse2::<syn::File>(tokens)
            .unwrap_or_else(|error| panic!("{path}: cannot inspect thread_local!: {error}"));
        let mut names = Vec::new();
        for item in body.items {
            let syn::Item::Static(binding) = item else {
                panic!("{path}: unexpected thread_local! declaration");
            };
            if !test_code(&binding.attrs) {
                names.push(binding.ident.to_string());
            }
        }
        if !names.is_empty() {
            owners.push(format!("{path}:{}", names.join(",")));
        }
    }
    owners
}

#[test]
fn shipping_crates_record_every_production_thread_local() {
    let mut actual = BTreeMap::new();
    for (name, roots) in shipping_crate_roots() {
        let root = crates_root().join(&name).join("src");
        let (files, _) = crate_panic_sites(&roots);
        let mut owners = Vec::new();
        for file in files.into_keys() {
            let path = file
                .strip_prefix(&root)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/");
            let text = std::fs::read_to_string(&file).unwrap();
            owners.extend(thread_locals(&path, &text));
        }
        owners.sort();
        actual.insert(name, owners);
    }
    let expected: BTreeMap<_, Vec<_>> = THREAD_LOCALS
        .into_iter()
        .map(|(name, owners)| {
            (
                name.to_owned(),
                owners.iter().map(|s| s.to_string()).collect(),
            )
        })
        .collect();
    assert_eq!(
        actual, expected,
        "production thread_local! inventory changed. Remove new globals and lower the table when deleting old ones"
    );
}

#[test]
fn thread_local_inventory_tracks_qualified_and_local_blocks_and_skips_test_hooks() {
    let source = r#"
        #[cfg(test)] mod fixtures { thread_local! { static TEST: u8 = 1; } }
        #[cfg(feature = "test-support")] thread_local! { static HOOK: u8 = 0; }
        fn f() {
            let _ = "thread_local! { static STRING: u8 = 0; }";
            std::thread_local! { static A: u8 = const { 0 }; static B: u8 = 1 }
        }
        #[cfg(not(test))]
        thread_local! { #[cfg(test)] static T: u8 = 1; pub static C: u8 = 2; }
    "#;
    assert_eq!(
        thread_locals("owner.rs", source),
        ["owner.rs:A,B", "owner.rs:C"]
    );
}
