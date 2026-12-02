//! Keeps mixed Rust and TypeScript executors on the same protocol until the lift.

use garcon_link::rpc_protocol::EXECUTOR_PROTOCOL_REVISION;

#[test]
fn executor_protocol_revision_matches_the_typescript_source() {
    let source = include_str!("../../../legacy/server/remote/transport/rpc-protocol.ts");
    let mut declarations = source.lines().filter_map(|line| {
        line.trim()
            .strip_prefix("export const EXECUTOR_PROTOCOL_REVISION")
    });
    let declaration = declarations
        .next()
        .expect("TypeScript protocol revision declaration");
    assert!(
        declarations.next().is_none(),
        "ambiguous TypeScript protocol revision"
    );
    let revision = declaration
        .trim()
        .strip_prefix('=')
        .and_then(|value| value.trim().strip_suffix(';'))
        .expect("TypeScript protocol revision must be a decimal literal")
        .parse::<u32>()
        .expect("valid TypeScript protocol revision");
    assert_eq!(
        EXECUTOR_PROTOCOL_REVISION, revision,
        "mixed executor handshake version"
    );
}
