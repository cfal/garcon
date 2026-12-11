use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use super::{provider_evidence_links, provider_evidence_rows};

const PINNED: &[(&str, &str, &str)] = &[
    (
        "claude",
        "claudeDriver",
        "startScriptedClaudeTestEnvironment",
    ),
    ("codex", "codexDriver", "startScriptedCodexTestEnvironment"),
    ("pi", "piDriver", "startScriptedPiTestEnvironment"),
    (
        "opencode",
        "openCodeDriver",
        "startScriptedOpenCodeTestEnvironment",
    ),
    (
        "antigravity",
        "antigravityDriver",
        "startScriptedAntigravityTestEnvironment",
    ),
];

const BEST_EFFORT: &[&str] = &["amp", "cursor", "factory"];
const DIRECT: &[(&str, &str)] = &[
    ("direct-anthropic-compatible", "directAnthropicDriver"),
    ("direct-openai-compatible", "directOpenAiDriver"),
    (
        "direct-openai-responses-compatible",
        "directOpenAiResponsesDriver",
    ),
];

fn assert_registered_fixtures(read: &impl Fn(&str) -> String) {
    let drivers = read("integration-tests/tests/sacs/drivers.ts");
    let (_, registry) = drivers
        .split_once("export const allSacsScriptedDriverFactories")
        .unwrap();
    let (_, registry) = registry.split_once("= [\n").unwrap();
    let (registry, _) = registry.split_once("\n];").unwrap();
    let registered: BTreeSet<_> = registry
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//"))
        .map(|line| {
            let entry = line.strip_suffix(',').unwrap();
            if entry.starts_with("...(") {
                entry
                    .split_once(" ? [")
                    .unwrap()
                    .1
                    .strip_suffix("] : [])")
                    .unwrap()
            } else {
                entry
            }
        })
        .collect();
    assert_eq!(
        registered,
        PINNED
            .iter()
            .map(|&(_, driver, _)| driver)
            .chain(DIRECT.iter().map(|&(_, driver)| driver))
            .collect::<BTreeSet<_>>(),
        "A changed SACS roster needs an explicit tier decision"
    );
    for &(provider, driver, fixture) in PINNED {
        let (_, implementation) = drivers.split_once(&format!("const {driver}:")).unwrap();
        let (implementation, _) = implementation.split_once("\n};").unwrap();
        assert!(implementation.contains(&format!("id: '{provider}'")));
        assert!(implementation.contains(&format!("{fixture}(")));
        let support = read(&format!("integration-tests/support/scripted-{provider}.ts"));
        assert!(support.contains(&format!("function {fixture}(")));
    }
    for &(provider, driver) in DIRECT {
        assert!(drivers.contains(&format!("const {driver} = directDriver(\n  '{provider}'")));
    }
    assert!(
        read("integration-tests/tests/server/shell-agent.test.ts")
            .contains("withIntegrationFixture"),
        "Shell needs its registered process integration suite"
    );
    assert!(
        read("integration-tests/tests/sacs/native-history-import.test.ts")
            .contains("sacsScriptedDriverFactories"),
        "Direct needs its registered scripted-protocol SACS suite"
    );
}

fn assert_pinned_binaries(read: &impl Fn(&str) -> String) {
    let manifest = read("integration-tests/package.json");
    let manifest: serde_json::Value = garcon_js::json::from_str(&manifest).unwrap();
    assert!(
        manifest["scripts"]["test:sacs"]
            .as_str()
            .unwrap()
            .contains("tests/sacs")
    );
    assert!(
        manifest["scripts"]["test:server:lane"]
            .as_str()
            .unwrap()
            .contains("run-server-tests.ts")
    );
    for (package, binary) in [
        ("@anthropic-ai/claude-code", "claude"),
        ("@openai/codex", "codex"),
        ("@earendil-works/pi-coding-agent", "pi"),
        ("opencode-ai", "opencode"),
    ] {
        let version = manifest["devDependencies"][package].as_str().unwrap();
        let mut parts = version.split('.');
        assert!(
            parts.clone().count() == 3
                && parts.all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit())),
            "{binary} must come from an exactly pinned package, not {version}"
        );
    }
    for (path, binding) in [
        (
            "integration-tests/support/live-claude.ts",
            "../node_modules/.bin/claude",
        ),
        (
            "integration-tests/support/live-codex.ts",
            "GARCON_CODEX_CLI: CODEX_BINARY",
        ),
        (
            "integration-tests/support/scripted-codex.ts",
            "upstreamUrl: model.responsesUrl",
        ),
        (
            "integration-tests/support/scripted-claude.ts",
            "ANTHROPIC_BASE_URL: model.baseUrl",
        ),
        (
            "integration-tests/support/scripted-pi.ts",
            "GARCON_PI_BINARY: PI_BINARY",
        ),
        (
            "integration-tests/support/pinned-agent-binaries.ts",
            "join(binDirectory, 'codex')",
        ),
        (
            "integration-tests/support/pinned-agent-binaries.ts",
            "join(binDirectory, 'pi')",
        ),
        (
            "integration-tests/support/scripted-opencode.ts",
            "../node_modules/.bin/opencode",
        ),
        (
            "integration-tests/support/scripted-opencode.ts",
            "GARCON_TEST_OPENCODE_REAL_BINARY: OPENCODE_BINARY",
        ),
    ] {
        assert!(
            read(path).contains(binding),
            "{path} lost fixture binding {binding}"
        );
    }
    let gate = read(".github/workflows/integration-tests.yml");
    assert!(gate.contains("bun install --frozen-lockfile"));
    assert!(gate.contains("antigravity_bin=\"$(bun scripts/install-antigravity-cli.ts)\""));
    assert!(gate.contains("ANTIGRAVITY_BIN=$antigravity_bin"));
    let installer = read("scripts/install-antigravity-cli.ts");
    assert!(installer.contains("fileSha512(staged) !== release.binarySha512"));
    let support = read("integration-tests/support/scripted-antigravity.ts");
    assert!(support.contains("GARCON_ANTIGRAVITY_BINARY: ANTIGRAVITY_BINARY"));
}

fn direct_integration_ids(crates: &Path) -> Vec<String> {
    let contract = fs::read_to_string(crates.join("garcon-contract/src/agents.rs")).unwrap();
    let mut ids = Vec::new();
    let mut directories = vec![crates.join("garcon-agent-direct/src")];
    while let Some(directory) = directories.pop() {
        for path in fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
        {
            if path.is_dir() {
                directories.push(path);
                continue;
            }
            let source = fs::read_to_string(&path).unwrap();
            for implementation in source.split("impl AgentIntegrationClass for ").skip(1) {
                let (_, body) = implementation
                    .split_once("fn integration_id(&self) -> &str {")
                    .unwrap_or_else(|| panic!("{path:?} implements an integration without an id"));
                let expression = body.split_once('}').unwrap().0.trim();
                ids.push(
                    resolve_integration_id(expression, &source, &contract).unwrap_or_else(|| {
                        panic!("{path:?} integration id {expression} cannot be resolved")
                    }),
                );
            }
        }
    }
    ids
}

fn resolve_integration_id(expression: &str, source: &str, contract: &str) -> Option<String> {
    if let Some(literal) = expression.strip_prefix('"') {
        return literal.strip_suffix('"').map(str::to_owned);
    }
    let words: Vec<_> = source
        .split(|character: char| !(character.is_alphanumeric() || character == '_'))
        .filter(|word| !word.is_empty())
        .collect();
    let constant = words
        .windows(3)
        .find(|window| window[1] == "as" && window[2] == expression)
        .map_or(expression, |window| window[0]);
    let declaration = format!("const {constant}: &str = \"");
    [source, contract].into_iter().find_map(|text| {
        let (_, value) = text.split_once(&declaration)?;
        Some(value.split_once('"')?.0.to_owned())
    })
}

#[test]
fn tlv5_l12_04_provider_evidence_matches_the_required_non_live_tiers() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = crate_dir.join("../..");
    let tests = crate_dir.join("tests");
    let native_providers: BTreeSet<_> = fs::read_dir(crate_dir.parent().unwrap())
        .unwrap()
        .map(Result::unwrap)
        .filter_map(|entry| {
            let name = entry.file_name();
            let provider = name.to_str()?.strip_prefix("garcon-agent-")?;
            entry
                .path()
                .join("Cargo.toml")
                .is_file()
                .then(|| provider.to_owned())
        })
        .flat_map(|provider| match provider.as_str() {
            "direct" => direct_integration_ids(crate_dir.parent().unwrap()),
            _ => vec![provider],
        })
        .collect();
    let catalogued_providers: BTreeSet<_> = PINNED
        .iter()
        .map(|&(name, _, _)| name)
        .chain(DIRECT.iter().map(|&(name, _)| name))
        .chain(BEST_EFFORT.iter().copied())
        .chain(["shell"])
        .map(str::to_owned)
        .collect();
    assert_eq!(
        native_providers, catalogued_providers,
        "Every native provider needs a documented tier"
    );
    let read = |path: &str| {
        fs::read_to_string(root.join(path)).unwrap_or_else(|error| panic!("{path}: {error}"))
    };
    assert_registered_fixtures(&read);
    assert_pinned_binaries(&read);
    let map = fs::read_to_string(tests.join("cts-coverage.md")).unwrap();
    let mut scripted_providers = BTreeSet::new();
    let mut best_effort_units = BTreeSet::new();
    let mut suite_sources = BTreeMap::new();
    for [id, provider, tier, evidence, _] in provider_evidence_rows(&map) {
        let pinned = PINNED.iter().find(|&&(name, _, _)| name == provider);
        let direct = DIRECT.iter().any(|&(name, _)| name == provider);
        assert!(
            catalogued_providers.contains(provider),
            "{id}/{provider} has no tier policy"
        );
        let provider_crate = if direct {
            "../../garcon-agent-direct/".to_owned()
        } else {
            format!("../../garcon-agent-{provider}/")
        };
        let native_test = |path: &str| {
            path.starts_with(&provider_crate) && path.ends_with(".rs") && tests.join(path).is_file()
        };
        let mut cited_fixture = |path: &str| {
            let Some(path_in_suite) = path.strip_prefix("../../../integration-tests/tests/") else {
                return false;
            };
            if !path.ends_with(".test.ts") {
                return false;
            }
            let source = suite_sources
                .entry(path.to_owned())
                .or_insert_with(|| fs::read_to_string(tests.join(path)).unwrap());
            if path_in_suite.starts_with("sacs/") {
                return source.contains("sacsScriptedDriverFactories");
            }
            path_in_suite.starts_with("server/")
                && pinned.is_some_and(|&(_, _, fixture)| source.contains(&format!("{fixture}(")))
        };
        let links = || provider_evidence_links(evidence).map(|(_, path)| path);
        match tier {
            "scripted" => {
                assert!(
                    pinned.is_some() && links().any(&mut cited_fixture),
                    "{id}/{provider} claims scripted evidence without a registered pinned fixture"
                );
                scripted_providers.insert(provider);
            }
            "unit" => {
                assert!(
                    links().any(native_test),
                    "{id}/{provider} has no provider-local unit evidence"
                );
                best_effort_units.insert(provider);
            }
            "conformance" => {
                assert!(
                    links().any(|path| native_test(path)
                        && fs::read_to_string(tests.join(path))
                            .unwrap()
                            .contains("run_agent_integration_conformance(")),
                    "{id}/{provider} has no provider interface conformance test"
                );
            }
            "protocol fake" => {
                assert!(
                    (pinned.is_some() || direct)
                        && links().any(|path| native_test(path)
                            || direct
                                && path.starts_with("../../../integration-tests/tests/sacs/")
                                && cited_fixture(path)
                            || path.starts_with(&format!(
                                "../../../integration-tests/tests/server/{provider}-"
                            )) && !cited_fixture(path)),
                    "{id}/{provider} has no provider-owned protocol fake"
                );
            }
            _ => panic!("{id}/{provider} names unknown tier {tier}"),
        }
    }
    assert_eq!(
        scripted_providers,
        PINNED
            .iter()
            .map(|&(name, _, _)| name)
            .collect::<BTreeSet<_>>()
    );
    for &provider in BEST_EFFORT {
        assert!(
            best_effort_units.contains(provider),
            "{provider} needs unit evidence"
        );
    }
    for (provider, converter) in [
        ("amp", "tool-use-converter"),
        ("cursor", "event-converter"),
        ("factory", "tool-use-converter"),
    ] {
        let cases = read(&format!(
            "crates/garcon-agent-{provider}/tests/cases/{converter}/cases.jsonl"
        ));
        assert!(
            cases.lines().any(|line| !line.trim().is_empty()),
            "{provider} needs recorded converter evidence"
        );
    }
}
