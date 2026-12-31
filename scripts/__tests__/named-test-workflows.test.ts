import { expect, test } from 'bun:test';
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';

const root = resolve(import.meta.dir, '../..');
const CHECKER = 'bun scripts/check-cargo-test-names.ts';
const TEST_PATH = /^[A-Za-z0-9_]+(?:::[A-Za-z0-9_]+)*$/;
const BASH_PIPEFAIL_ON = /^set\s+(?:-[a-zA-Z]+\s+)*-[a-zA-Z]*o\s+pipefail$/;
const BASH_PIPEFAIL_OFF = /^set\s+.*\+.*\bpipefail\b/;
const GREP_LINE = /^grep\s+-Fxq?\s+'test ([^']+) \.\.\. ok'\s+(\S+)$/;

type Step = {
  name?: unknown;
  run?: unknown;
  shell?: string;
  if?: unknown;
  'continue-on-error'?: unknown;
  'working-directory'?: unknown;
};

type RunDefaults = { shell?: string; 'working-directory'?: string };

type ParsedWorkflow = {
  on?: { push?: { paths?: string[] }; pull_request?: { paths?: string[] } };
  defaults?: { run?: RunDefaults };
  jobs?: Record<string, { 'runs-on'?: string; defaults?: { run?: RunDefaults }; steps?: Step[] }>;
};

function readWorkflows(dir: string): Record<string, ParsedWorkflow> {
  const entries: [string, ParsedWorkflow][] = [];
  const byName = new Map<string, string>();
  const files = readdirSync(dir)
    .filter(file => file.endsWith('.yml') || file.endsWith('.yaml'))
    .sort();
  for (const file of files) {
    const name = file.replace(/\.ya?ml$/, '');
    const previous = byName.get(name);
    if (previous !== undefined) {
      throw new Error(`Duplicate workflow name ${name} in ${previous} and ${file}`);
    }
    byName.set(name, file);
    entries.push([name, Bun.YAML.parse(readFileSync(resolve(dir, file), 'utf8')) as ParsedWorkflow]);
  }
  return Object.fromEntries(entries);
}

const workflowDir = resolve(root, '.github/workflows');
const workflows = readWorkflows(workflowDir);
const workflowNames = Object.keys(workflows);

const UNFILTERED: Record<string, string[]> = {
  'rust-parity/rust-parity/Run Rust unit tests': [
    'cargo test --locked --profile ci-test 2>&1 | tee "$RUNNER_TEMP/unit-tests.log"',
  ],
  'rust-windows/windows-smoke/Test worker confinement and cleanup on parent loss': [
    'cargo test --locked -p garcon-eval-client --lib --test supervision',
  ],
  'rust-windows/windows-smoke/Test local CLI IPC with two Windows accounts': [
    'cargo test --locked -p garcon-ipc --lib -- --show-output',
  ],
  'rust-windows/windows-smoke/Test the controller': [
    'cargo test --locked -p garcon-controller --lib -- --show-output *> $log',
  ],
  'rust-windows/windows-smoke/Test the executor': [
    'cargo test --locked -p garcon-executor --lib',
  ],
  'rust-macos/macos-smoke/Test worker confinement and cleanup on parent loss': [
    'cargo test --locked -p garcon-eval-client --lib --test supervision',
  ],
  'rust-macos/macos-smoke/Test the shared contract library': [
    'cargo test --locked -p garcon-contract --lib',
  ],
};

const PINNED_STEPS: Record<string, string[]> = {
  'rust-windows/windows-smoke/Test Windows provider process job ownership': [
    'log="$RUNNER_TEMP/provider-jobs.log"',
    'status=0',
    'cargo test --locked -p garcon-agents-common --lib lifecycle::process_group::windows_tests:: -- --test-threads=1 --show-output > "$log" 2>&1 || status=$?',
    'cat "$log"',
    'if [ "$status" -ne 0 ]; then exit "$status"; fi',
    "grep -Fxq 'test lifecycle::process_group::windows_tests::both_constructors_assign_before_resume ... ok' \"$RUNNER_TEMP/provider-jobs.log\"",
    "grep -Fxq 'test lifecycle::process_group::windows_tests::assignment_denied_never_runs_provider ... ok' \"$RUNNER_TEMP/provider-jobs.log\"",
    "grep -Fxq 'test lifecycle::process_group::windows_tests::cancelled_launch_never_resumes ... ok' \"$RUNNER_TEMP/provider-jobs.log\"",
    "grep -Fxq 'test lifecycle::process_group::windows_tests::cancel_drop_and_reader_unwind_close_the_job ... ok' \"$RUNNER_TEMP/provider-jobs.log\"",
    "grep -Fxq 'test lifecycle::process_group::windows_tests::leader_exit_sweeps_pipe_holder ... ok' \"$RUNNER_TEMP/provider-jobs.log\"",
    "grep -Fxq 'test lifecycle::process_group::windows_tests::nested_job_preserves_outer_sibling ... ok' \"$RUNNER_TEMP/provider-jobs.log\"",
    "grep -Fxq 'test lifecycle::process_group::windows_tests::worker_exit_closes_last_handle ... ok' \"$RUNNER_TEMP/provider-jobs.log\"",
    "grep -q '^test result: ok\\. 7 passed; 0 failed; 0 ignored;' \"$RUNNER_TEMP/provider-jobs.log\"",
  ],
  'rust-windows/windows-smoke/Test provider server descendant custody': [
    'log="$RUNNER_TEMP/codex-custody.log"',
    'cargo test --locked -p garcon-agent-codex --lib app_server::client::tests::app_server_exit_sweeps_descendants -- --exact >"$log" 2>&1 || { cat "$log"; exit 1; }',
    'cat "$log"',
    "grep -Fxq 'test app_server::client::tests::app_server_exit_sweeps_descendants ... ok' \"$log\"",
    "grep -q '^test result: ok\\. 1 passed; 0 failed; 0 ignored;' \"$log\"",
    'log="$RUNNER_TEMP/opencode-custody.log"',
    'cargo test --locked -p garcon-agent-opencode --lib server_instance::server_exit_sweeps_descendants -- --exact >"$log" 2>&1 || { cat "$log"; exit 1; }',
    'cat "$log"',
    "grep -Fxq 'test server_instance::server_exit_sweeps_descendants ... ok' \"$log\"",
    "grep -q '^test result: ok\\. 1 passed; 0 failed; 0 ignored;' \"$log\"",
  ],
  'rust-windows/windows-smoke/Test provider CLI descendant custody': [
    'failed=0',
    'log="$RUNNER_TEMP/single_query.log"',
    'cargo test --locked -p garcon-agent-codex --lib app_server::run_single_query::single_query_exit_sweeps_descendants -- --exact >"$log" 2>&1 || failed=1',
    'cat "$log"',
    "grep -Fxq 'test app_server::run_single_query::single_query_exit_sweeps_descendants ... ok' \"$log\" || failed=1",
    "grep -q '^test result: ok\\. 1 passed; 0 failed; 0 ignored;' \"$log\" || failed=1",
    'log="$RUNNER_TEMP/login_status.log"',
    'cargo test --locked -p garcon-agent-codex --lib auth::login_status_exit_sweeps_descendants -- --exact >"$log" 2>&1 || failed=1',
    'cat "$log"',
    "grep -Fxq 'test auth::login_status_exit_sweeps_descendants ... ok' \"$log\" || failed=1",
    "grep -q '^test result: ok\\. 1 passed; 0 failed; 0 ignored;' \"$log\" || failed=1",
    'log="$RUNNER_TEMP/model_discovery.log"',
    'cargo test --locked -p garcon-agent-pi --lib models::model_discovery_exit_sweeps_descendants -- --exact >"$log" 2>&1 || failed=1',
    'cat "$log"',
    "grep -Fxq 'test models::model_discovery_exit_sweeps_descendants ... ok' \"$log\" || failed=1",
    "grep -q '^test result: ok\\. 1 passed; 0 failed; 0 ignored;' \"$log\" || failed=1",
    'log="$RUNNER_TEMP/browser_login.log"',
    'cargo test --locked -p garcon-agents-common --lib auth::cli_login_controller::browser_login_exit_sweeps_descendants -- --exact >"$log" 2>&1 || failed=1',
    'cat "$log"',
    "grep -Fxq 'test auth::cli_login_controller::browser_login_exit_sweeps_descendants ... ok' \"$log\" || failed=1",
    "grep -q '^test result: ok\\. 1 passed; 0 failed; 0 ignored;' \"$log\" || failed=1",
    'exit "$failed"',
  ],
  'rust-windows/windows-smoke/Test provider CLI update descendant custody': [
    'log="$RUNNER_TEMP/cli-update-custody.log"',
    'suite=cli_update::cli_update_service::custody',
    'cargo test --locked -p garcon-agents-common --lib "$suite::" >"$log" 2>&1 || { cat "$log"; exit 1; }',
    'cat "$log"',
    'for case in leader_exit cancellation timeout; do',
    '  grep -Fxq "test ${suite}::${case}_sweeps_descendants ... ok" "$log"',
    'done',
    "grep -q '^test result: ok\\. 3 passed; 0 failed; 0 ignored;' \"$log\"",
  ],
  'rust-windows/windows-smoke/Test Windows CLI teardown descendant identification': [
    "$log = Join-Path $env:RUNNER_TEMP 'cli-teardown-descendants.log'",
    'cargo test --locked -p garcon-cli --test integration ipc_teardown_descendants:: *> $log',
    '$result = $LASTEXITCODE',
    'Get-Content $log',
    'if ($result -ne 0) { exit $result }',
    '$expected = @(',
    "  'ipc_teardown_descendants::accepts_children_at_both_parent_lifetime_bounds'",
    "  'ipc_teardown_descendants::rejects_an_unrelated_child_older_than_its_apparent_parent'",
    "  'ipc_teardown_descendants::rejects_children_of_a_replacement_parent_even_if_it_has_already_exited'",
    "  'ipc_teardown_descendants::reports_a_late_survivor_of_an_exited_parent_and_tracks_its_children'",
    ')',
    'bun scripts/check-cargo-test-names.ts $log @expected',
    'if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }',
    "$env:GARCON_TEST_RUST_CLI_PROBE = Join-Path $pwd 'target/debug/examples/ipc-restart-probe.exe'",
    'bun test integration-tests/tests/windows/ipc-teardown-probe.test.ts',
  ],
  'rust-macos/macos-smoke/Test the local IPC endpoint': [
    'log="$RUNNER_TEMP/ipc-endpoint.log"',
    'cargo test --locked -p garcon-ipc --lib -- --show-output | tee "$log"',
    "grep -Fx 'test unix::tests::both_roles_count_encoded_bytes_including_the_leaf ... ok' \"$log\"",
    "grep -Fx 'test unix::tests::peer_close_before_credential_check ... ok' \"$log\"",
    "echo 'Both roles bound a 103-byte path and refused a 104-byte path.'",
  ],
  'rust-macos/macos-smoke/Test the scheduled-prompt backup lookup order': [
    'log="$RUNNER_TEMP/scheduled-backup-lookup.log"',
    'cargo test --locked -p garcon-stores --features test-support --lib scheduled_prompts::store::tests::backup_lookup_ | tee "$log"',
    "grep -Fx 'test scheduled_prompts::store::tests::backup_lookup_prefers_utf16_order_over_utf8_byte_order ... ok' \"$log\"",
    "grep -q '^test result: ok\\. 1 passed; 0 failed; 0 ignored;' \"$log\"",
  ],
  'rust-property-exploration/explore/Build the library tests': [
    'cargo test --locked --profile ci-test --workspace --lib --no-run',
  ],
  'rust-property-exploration/explore/Require property tests in every crate that depends on proptest': [
    'set -euo pipefail',
    "manifests=$(grep -l '^proptest' crates/*/Cargo.toml)",
    'test -n "$manifests"',
    'for manifest in $manifests; do',
    '  crate=$(basename "$(dirname "$manifest")")',
    "  count=$(cargo test --locked --profile ci-test -p \"$crate\" --lib properties:: -- --list | grep -c ': test$' || true)",
    '  echo "$crate: $count property tests"',
    '  if [ "$count" -eq 0 ]; then',
    '    echo "$crate depends on proptest but has no library test in a properties module" >&2',
    '    exit 1',
    '  fi',
    'done',
  ],
  'rust-property-exploration/explore/Run the property tests with fresh random seeds': [
    'set -euo pipefail',
    'for round in $(seq 1 20); do',
    '  echo "Round $round"',
    '  cargo test --locked --profile ci-test --workspace --lib properties::',
    'done',
  ],
  'storage-decision-gate/capture-storage-evidence/Build matched lifecycle capture executables': [
    "$ErrorActionPreference = 'Stop'",
    'function Build-TestExecutable($Package, $TargetName, $Kind, [string[]] $TargetArgs) {',
    '  $manifest = (Resolve-Path -LiteralPath "crates/$Package/Cargo.toml").ProviderPath',
    '  $artifacts = @(cargo test --locked --release -p $Package @TargetArgs --no-run --message-format=json | ForEach-Object {',
    '    $message = ConvertFrom-Json -InputObject $_',
    "    if ($message.reason -eq 'compiler-artifact' -and $message.manifest_path -eq $manifest -and",
    '        $message.target.name -eq $TargetName -and $message.target.kind -contains $Kind -and',
    '        $message.profile.test -eq $true -and $message.executable) { $message.executable }',
    '  })',
    '  if ($LASTEXITCODE -ne 0) { throw "Cargo failed to build $Package/$TargetName ($LASTEXITCODE)" }',
    '  if ($artifacts.Count -ne 1 -or -not (Test-Path -LiteralPath $artifacts[0] -PathType Leaf)) {',
    '    throw "Expected exactly one existing executable in Cargo artifacts for $Package/$TargetName"',
    '  }',
    '  (Resolve-Path -LiteralPath $artifacts[0]).ProviderPath',
    '}',
    "$controller = Build-TestExecutable 'garcon-controller' 'garcon_controller' 'lib' @('--lib')",
    "$peer = Build-TestExecutable 'garcon-composition-tests' 'remote_client' 'test' @('--test', 'remote_client')",
    "$helperTest = 'callback_worker::serve_held_callbacks'",
    '$helperTests = & $peer --ignored --exact $helperTest --list',
    'if ($LASTEXITCODE -ne 0 -or $helperTests -notcontains "${helperTest}: test") {',
    '  throw "The remote_client test executable does not contain $helperTest"',
    '}',
    "$evidence = New-Item -ItemType Directory -Force -Path (Join-Path $env:RUNNER_TEMP 'storage-gate-evidence')",
    '$receipt = @{',
    '  schemaVersion = 1',
    '  executables = @(',
    "    @{ role = 'controller-harness'; path = $controller; sha256 = (Get-FileHash -LiteralPath $controller -Algorithm SHA256).Hash.ToLowerInvariant() }",
    "    @{ role = 'callback-worker'; path = $peer; sha256 = (Get-FileHash -LiteralPath $peer -Algorithm SHA256).Hash.ToLowerInvariant() }",
    '  )',
    '}',
    "$receipt | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $evidence.FullName 'storage-gate-executables.json') -Encoding utf8",
    'Add-Content -LiteralPath $env:GITHUB_ENV -Encoding utf8 -Value @(',
    '  "GARCON_GATE_CONTROLLER_EXE=$controller"',
    '  "GARCON_GATE_CALLBACK_PEER_EXE=$peer"',
    ')',
  ],
  'storage-decision-gate/capture-storage-evidence/Capture native direct SQLite measurements': [
    "$ErrorActionPreference = 'Stop'",
    "$evidence = New-Item -Force -ItemType Directory -Path (Join-Path $env:RUNNER_TEMP 'storage-gate-evidence')",
    "$scratch = New-Item -ItemType Directory -Path (Join-Path $env:RUNNER_TEMP 'storage-direct-workspace')",
    "$env:GARCON_GATE_DIRECT_OUTPUT = Join-Path $evidence.FullName 'storage-direct-native.json'",
    '$env:GARCON_GATE_DIRECT_ROOT = $scratch.FullName',
    'if ($IsWindows) {',
    '  $drive = [IO.Path]::GetPathRoot($scratch.FullName).Substring(0, 1)',
    '  $env:GARCON_GATE_FILESYSTEM = (Get-Volume -DriveLetter $drive).FileSystem',
    '} else {',
    '  $env:GARCON_GATE_FILESYSTEM = stat -f -c %T $scratch.FullName',
    '}',
    'cargo test --locked --release -p garcon-controller --lib storage_decision_gate::direct::captures_direct_storage -- --ignored --nocapture 2>&1 |',
    "  Tee-Object -FilePath (Join-Path $evidence.FullName 'storage-direct-native.log')",
    'if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }',
    '$artifact = Get-Content -Raw $env:GARCON_GATE_DIRECT_OUTPUT | ConvertFrom-Json',
    "if (-not $artifact.complete -or $artifact.rounds.Count -ne 12) { throw 'Incomplete direct SQLite capture' }",
  ],
  'storage-decision-gate/capture-storage-evidence/Capture direct SQLite measurements on a bind mount': [
    'set -euo pipefail',
    'evidence="$RUNNER_TEMP/storage-gate-evidence"',
    'workspace="$RUNNER_TEMP/storage-direct-bind-workspace"',
    'mkdir "$workspace"',
    'findmnt --target "$RUNNER_TEMP/storage-direct-workspace" --output SOURCE,MAJ:MIN,FSTYPE,TARGET,OPTIONS \\',
    "  > \"$evidence/storage-direct-native-findmnt.txt\" 2>&1 || echo '::warning::Could not read the native SQLite measurement mount'",
    'findmnt --target "$workspace" --output SOURCE,MAJ:MIN,FSTYPE,TARGET,OPTIONS \\',
    "  > \"$evidence/storage-direct-bind-source-findmnt.txt\" 2>&1 || echo '::warning::Could not read the bind-source SQLite measurement mount'",
    'cargo test --locked --release -p garcon-controller --lib --no-run --message-format=json > "$RUNNER_TEMP/direct-build.jsonl"',
    "mapfile -t binaries < <(jq -r 'select(.reason == \"compiler-artifact\" and .target.name == \"garcon_controller\" and .profile.test and .executable != null) | .executable' \"$RUNNER_TEMP/direct-build.jsonl\")",
    'test "${#binaries[@]}" -eq 1',
    'docker run --rm --user "$(id -u):$(id -g)" \\',
    '  --mount "type=bind,source=$workspace,target=/workspace" \\',
    '  --mount "type=bind,source=$evidence,target=/evidence" \\',
    '  --mount "type=bind,source=${binaries[0]},target=/usr/local/bin/storage-gate,readonly" \\',
    '  -e GARCON_GATE_DIRECT_ROOT=/workspace -e GARCON_GATE_DIRECT_OUTPUT=/evidence/storage-direct-bind.json \\',
    '  -e GARCON_GATE_STORAGE_CONTEXT=container-bind -e "GARCON_GATE_FILESYSTEM=$(stat -f -c %T "$workspace")" \\',
    '  -e "GARCON_GATE_DIRECT_COMMIT=$GITHUB_SHA" -e "GARCON_GATE_DIRECT_RUST=$(rustc --version)" \\',
    '  -e ImageOS -e ImageVersion ubuntu:26.04 \\',
    '  /usr/local/bin/storage-gate storage_decision_gate::direct::captures_direct_storage --ignored --nocapture \\',
    '  2>&1 | tee "$evidence/storage-direct-bind.log"',
    "jq -e '.complete and (.rounds | length == 12) and .metadata.storageContext == \"container-bind\" and .metadata.bindMount != null' \\",
    '  "$evidence/storage-direct-bind.json"',
  ],
  'storage-decision-gate/capture-storage-evidence/Measure warm inline history scans': [
    'set -euo pipefail',
    'scratch="$RUNNER_TEMP"',
    'if [[ "$RUNNER_OS" == Windows ]]; then scratch=$(cygpath -u "$scratch"); fi',
    'log="$scratch/storage-gate-evidence/storage-inline-history-scans.log"',
    'export CARGO_TERM_COLOR=never',
    'if ! cargo test --locked --release -p garcon-ledger --lib input_composition::measurement::measure_literal_history_scans \\',
    '  -- --ignored --exact --nocapture --test-threads=1 2>&1 | tee "$log"; then',
    "  echo '::warning::Warm inline history scan test failed; see storage-inline-history-scans.log'",
    '  exit 1',
    'fi',
    "if ! awk '",
    '  BEGIN {',
    '    ms = "[0-9]+[.][0-9][0-9][0-9]"',
    '    triple = "\\\\(" ms ", " ms ", " ms "\\\\)"',
    '    extra = "([[:blank:]]+rows_visited[[:blank:]]*[=:][[:blank:]]*[^[:space:]].*)?"',
    '    measurements = "^(1000|10000|100000) rows, min/median/max ms: compose=" triple " resend=" triple extra "$"',
    '  }',
    '  { sub(/\\r$/, ""); sub(/^test input_composition::measurement::measure_literal_history_scans [.][.][.] /, "") }',
    '  /^test result: ok[.] 1 passed; 0 failed; 0 ignored; 0 measured; / { passed++ }',
    '  /^[0-9]+ rows, min\\/median\\/max ms: / { rows++; if ($0 ~ measurements) seen[$1]++ }',
    '  END { exit !(passed == 1 && rows == 3 && seen[1000] == 1 && seen[10000] == 1 && seen[100000] == 1) }',
    "' \"$log\"; then",
    "  echo '::warning::Expected one passing history scan test with compose and resend min/median/max at 1k, 10k and 100k'",
    '  exit 1',
    'fi',
  ],
};

const EXPECTED_STEP_FIELDS: Record<string, Record<string, unknown>> = {
  'native-app/desktop/Test launcher navigation without debug assertions': { if: "runner.os == 'Linux'", shell: 'bash' },
  'rust-windows/windows-smoke/Test Windows provider process job ownership': { shell: 'bash' },
  'rust-windows/windows-smoke/Test provider server descendant custody': { shell: 'bash' },
  'rust-windows/windows-smoke/Test provider CLI descendant custody': { shell: 'bash' },
  'rust-windows/windows-smoke/Test provider CLI update descendant custody': { shell: 'bash' },
  'storage-decision-gate/capture-storage-evidence/Build matched lifecycle capture executables': { if: 'inputs.capture', shell: 'pwsh' },
  'storage-decision-gate/capture-storage-evidence/Capture native direct SQLite measurements': { if: 'inputs.capture-direct', shell: 'pwsh' },
  'storage-decision-gate/capture-storage-evidence/Capture direct SQLite measurements on a bind mount': { if: "inputs.capture-direct && runner.os == 'Linux'", shell: 'bash' },
  'storage-decision-gate/capture-storage-evidence/Measure warm inline history scans': { if: "inputs.capture && inputs.capture-direct && inputs.lifecycle-inline-control == ''", 'continue-on-error': true, shell: 'bash' },
};

function unquote(token: string): string {
  const match = /^(['"])([\s\S]*)\1$/.exec(token);
  return match ? match[2]! : token;
}

function logicalLines(run: string): string[] {
  const kept = run
    .split(/\r?\n/)
    .map(line => line.trim())
    .filter(line => line !== '' && !line.startsWith('#'));
  const lines: string[] = [];
  let pending = '';
  for (const line of kept) {
    pending = pending ? `${pending} ${line}` : line;
    if (pending.endsWith('\\') || pending.endsWith('`')) {
      pending = pending.slice(0, -1).trimEnd();
    } else {
      lines.push(pending);
      pending = '';
    }
  }
  if (pending) lines.push(pending);
  return lines;
}

function cargoLog(line: string): string | undefined {
  const tee = /\btee\s+("[^"]+"|'[^']+'|[^\s|;&]+)/.exec(line);
  if (tee) return unquote(tee[1]!);
  const redirect = /(?:^|\s)>\s*("[^"]+"|'[^']+'|\$\w+|[^\s|;&]+)/.exec(line);
  return redirect ? unquote(redirect[1]!) : undefined;
}

export function cargoTestProblems(parsed: ParsedWorkflow, label = ''): string[] {
  const problems: string[] = [];
  const usedTableKeys = new Set<string>();
  for (const [jobName, job] of Object.entries(parsed.jobs ?? {})) {
    (job.steps ?? []).forEach((step, stepIndex) => {
      if (typeof step.run !== 'string' || !step.run) return;
      const lines = logicalLines(step.run);
      const cargoLines: number[] = [];
      let multiOnLine = false;
      lines.forEach((line, index) => {
        const count = [...line.matchAll(/(?:^|[\s;|&(])cargo(?:\.exe)?(?:\s+\S+)*?\s+test(?=\s|$)/g)].length;
        if (count > 0) cargoLines.push(index);
        if (count > 1) multiOnLine = true;
      });

      const namePart = typeof step.name === 'string' && step.name ? step.name : `step[${stepIndex}]`;
      const stepLabel = label ? `${label}/${jobName}/${namePart}` : `${jobName}/${namePart}`;
      const tableKey = `${label}/${jobName}/${String(step.name)}`;
      const pinned = PINNED_STEPS[tableKey];
      if (pinned === undefined && cargoLines.length === 0) return;

      const expectedFields = EXPECTED_STEP_FIELDS[tableKey];
      if (expectedFields) usedTableKeys.add(tableKey);

      if (typeof step.name !== 'string' || !step.name) problems.push(`${stepLabel}: unnamed step runs cargo test`);
      const systemDefaultShell = job['runs-on']?.startsWith('windows') ? 'pwsh' : 'bash';
      const effectiveShell = step.shell ?? job.defaults?.run?.shell ?? parsed.defaults?.run?.shell ?? systemDefaultShell;
      for (const field of ['if', 'continue-on-error'] as const) {
        const expected = expectedFields && Object.hasOwn(expectedFields, field) ? expectedFields[field] : undefined;
        if (step[field] !== expected) {
          problems.push(field === 'if'
            ? `${stepLabel}: cargo test step has an if condition (${String(step[field])}, expected ${String(expected)})`
            : `${stepLabel}: cargo test step has continue-on-error (${String(step[field])}, expected ${String(expected)})`);
        }
      }
      const expectedShell = expectedFields && Object.hasOwn(expectedFields, 'shell') ? expectedFields.shell : systemDefaultShell;
      if ((pinned !== undefined || (expectedFields && Object.hasOwn(expectedFields, 'shell'))) && effectiveShell !== expectedShell) {
        problems.push(`${stepLabel}: shell is ${String(effectiveShell)}, expected ${String(expectedShell)}`);
      }

      if (pinned !== undefined) {
        usedTableKeys.add(tableKey);
        const actual = step.run.trimEnd().split('\n');
        if (actual.length !== pinned.length || actual.some((line, i) => line !== pinned[i])) {
          problems.push(`${stepLabel}: pinned step lines changed`);
        }
        return;
      }

      const unfiltered = [...(UNFILTERED[tableKey] ?? [])];
      if (UNFILTERED[tableKey]) usedTableKeys.add(tableKey);
      const isPowerShell = effectiveShell === 'pwsh' || effectiveShell === 'powershell';

      cargoLines.forEach((lineIdx, position) => {
        const line = lines[lineIdx]!;
        const labelHere = `${stepLabel}: ${line}`;
        const unfilteredAt = unfiltered.indexOf(line);
        if (unfilteredAt !== -1) {
          unfiltered.splice(unfilteredAt, 1);
          return;
        }
        if (isPowerShell) {
          problems.push(`${labelHere}: unpinned cargo test in PowerShell`);
          return;
        }
        if (multiOnLine || !line.startsWith('cargo test ') || line.includes('&&') || line.includes('||') || line.includes(';')) {
          problems.push(`${labelHere}: cargo test is not a plain command at line start`);
        }
        const log = cargoLog(line);
        if (!log) problems.push(`${labelHere}: cargo test does not write a log`);
        if (!lines.slice(0, lineIdx).some(entry => BASH_PIPEFAIL_ON.test(entry))) {
          problems.push(`${stepLabel}: pipefail is not set before cargo test`);
        }
        if (lines.some(entry => BASH_PIPEFAIL_OFF.test(entry))) {
          problems.push(`${stepLabel}: pipefail is switched off`);
        }

        const end = position + 1 < cargoLines.length ? cargoLines[position + 1]! : lines.length;
        const names: string[] = [];
        for (let index = lineIdx + 1; index < end; index++) {
          const entry = lines[index]!;
          if (entry.startsWith(CHECKER)) {
            const args = entry.split(/\s+/).slice(2).map(unquote);
            if (args.length < 2) problems.push(`${labelHere}: checker has an empty test name list`);
            if (log && args[0] !== log) problems.push(`${labelHere}: checker reads ${args[0]} instead of ${log}`);
            for (const name of args.slice(1)) {
              if (TEST_PATH.test(name)) names.push(name);
              else problems.push(`${labelHere}: invalid test name "${name}"`);
            }
          } else {
            const grep = GREP_LINE.exec(entry);
            if (grep && log && unquote(grep[2]!) === log) {
              const raw = grep[1]!;
              const suffix = ' - should panic';
              const name = raw.endsWith(suffix) ? raw.slice(0, -suffix.length) : raw;
              if (TEST_PATH.test(name)) names.push(name);
              else problems.push(`${labelHere}: invalid test name "${name}"`);
            }
          }
        }
        if (names.length === 0) problems.push(`${labelHere}: no checker or grep -Fx names guard this cargo test`);
        if (new Set(names).size !== names.length) problems.push(`${labelHere}: duplicate test names in guard`);
      });

      if (unfiltered.length > 0) problems.push(`${stepLabel}: unfiltered table command missing: ${unfiltered.join(' | ')}`);
    });
  }

  if (label) {
    for (const key of new Set([...Object.keys(UNFILTERED), ...Object.keys(PINNED_STEPS), ...Object.keys(EXPECTED_STEP_FIELDS)])) {
      if (key.startsWith(`${label}/`) && !usedTableKeys.has(key)) {
        problems.push(`table entry did not match a step: ${key}`);
      }
    }
  }
  return problems;
}

const BASH_LINES = [
  'set -o pipefail',
  'cargo test --locked -p garcon-ledger --lib blocking_store::tests:: | tee "$RUNNER_TEMP/ledger.log"',
  `${CHECKER} "$RUNNER_TEMP/ledger.log" suite::alpha suite::beta`,
];

const GREP_LINES = [
  'set -o pipefail',
  'cargo test --locked -p garcon-stores --lib backup_lookup_ | tee "$RUNNER_TEMP/backup.log"',
  "grep -Fx 'test scheduled_prompts::backup_lookup_one ... ok' \"$RUNNER_TEMP/backup.log\"",
  "grep -Fx 'test scheduled_prompts::backup_lookup_two ... ok' \"$RUNNER_TEMP/backup.log\"",
];

function bashProblems(lines: string[], overrides: Record<string, unknown> = {}): string[] {
  return cargoTestProblems({
    jobs: { smoke: { 'runs-on': 'ubuntu-latest', steps: [{ name: 'guard', run: lines.join('\n'), ...overrides }] } },
  });
}

test('the real workflows pass the cargo test guard rules without changing any step', () => {
  expect(workflowNames.length).toBeGreaterThanOrEqual(20);
  expect(workflowNames).toEqual(expect.arrayContaining([
    'native-app', 'rust-dist', 'rust-property-exploration', 'storage-decision-gate',
    'rust-parity', 'rust-windows', 'rust-macos', 'bombadil', 'docs', 'web-tests',
  ]));
  for (const name of workflowNames) {
    expect(cargoTestProblems(workflows[name]!, name), name).toEqual([]);
  }
  expect(workflows['rust-dist']).toBeDefined();
  expect(workflows['rust-parity']!.jobs!['rust-parity']!.steps!.map(step => step.name)).toContain('Exercise the native worker in both dial directions');
  const nativeWorkerStep = workflows['rust-parity']!.jobs!['rust-parity']!.steps!.find(step => step.name === 'Exercise the native worker in both dial directions');
  expect(nativeWorkerStep?.run).not.toContain('2>&1');
  expect(bashProblems(BASH_LINES)).toEqual([]);
  expect(bashProblems(GREP_LINES)).toEqual([]);
  expect(bashProblems(['set -euo pipefail', BASH_LINES[1]!, `${CHECKER} "$RUNNER_TEMP/ledger.log" \\`, '  suite::alpha \\', '  suite::beta'])).toEqual([]);
  expect(bashProblems([
    'set -o pipefail',
    'cargo test --lib a | tee "$RUNNER_TEMP/ledger.log"',
    `${CHECKER} "$RUNNER_TEMP/ledger.log" suite::a`,
  ])).toEqual([]);
});

test('should-panic grep lines are accepted by name', () => {
  expect(bashProblems([
    BASH_LINES[0]!,
    BASH_LINES[1]!,
    "grep -Fx 'test suite::panics - should panic ... ok' \"$RUNNER_TEMP/ledger.log\"",
  ])).toEqual([]);
});

const bashWithoutPipefail = BASH_LINES.filter(line => line !== 'set -o pipefail');

test.each<[string, string[], Record<string, unknown>, string]>([
  ['unnamed step', BASH_LINES, { name: undefined }, 'unnamed step'],
  ['extra spaces between cargo and test', BASH_LINES.map(l => l.replace('cargo test', 'cargo    test')), {}, 'not a plain command'],
  ['cargo toolchain', BASH_LINES.map(l => l.replace('cargo test', 'cargo +1.99.1 test')), {}, 'not a plain command'],
  ['cargo.exe test', BASH_LINES.map(l => l.replace('cargo test', 'cargo.exe test')), {}, 'not a plain command'],
  ['global option before test', BASH_LINES.map(l => l.replace('cargo test', 'cargo --color always test')), {}, 'not a plain command'],
  ['FOO=1 prefix', BASH_LINES.map(l => l.replace('cargo test', 'FOO=1 cargo test')), {}, 'not a plain command'],
  ['if ! prefix', BASH_LINES.map(l => l.replace('cargo test', 'if ! cargo test')), {}, 'not a plain command'],
  ['& background prefix', BASH_LINES.map(l => l.replace('cargo test', '& cargo test')), {}, 'not a plain command'],
  ['chained behind &&', BASH_LINES.map(l => l.replace('cargo test', 'true && cargo test')), {}, 'not a plain command'],
  ['trailing && command', [BASH_LINES[0]!, `${BASH_LINES[1]} && echo done`, BASH_LINES[2]!], {}, 'not a plain command'],
  ['two cargo tests on one line', [BASH_LINES[0]!, `${BASH_LINES[1]}; cargo test --lib b`, BASH_LINES[2]!], {}, 'not a plain command'],
  ['second unchecked command in checker step', [...BASH_LINES, 'cargo test --locked -p garcon-base --lib other'], {}, 'does not write a log'],
  ['second unchecked command in grep step', [...GREP_LINES, 'cargo test --locked -p garcon-base --lib other | tee "$RUNNER_TEMP/other.log"'], {}, 'no checker or grep'],
  ['checker commented out', BASH_LINES.map(l => l.startsWith(CHECKER) ? `# ${l}` : l), {}, 'no checker or grep'],
  ['pipefail missing', bashWithoutPipefail, {}, 'pipefail is not set before'],
  ['pipefail in a comment', bashWithoutPipefail.concat('# set -o pipefail'), {}, 'pipefail is not set before'],
  ['pipefail too late', [bashWithoutPipefail[0]!, 'set -o pipefail', ...bashWithoutPipefail.slice(1)], {}, 'pipefail is not set before'],
  ['pipefail switched off after cargo', [...BASH_LINES, 'set +o pipefail'], {}, 'pipefail is switched off'],
  ['pipefail switched off before cargo', [BASH_LINES[0]!, 'set +o pipefail', ...BASH_LINES.slice(1)], {}, 'pipefail is switched off'],
  ['empty checker name list', [BASH_LINES[0]!, BASH_LINES[1]!, `${CHECKER} "$RUNNER_TEMP/ledger.log"`], {}, 'empty test name list'],
  ['duplicate checker names', [BASH_LINES[0]!, BASH_LINES[1]!, `${CHECKER} "$RUNNER_TEMP/ledger.log" suite::alpha suite::alpha`], {}, 'duplicate test names'],
  ['grep names for another log only', [BASH_LINES[0]!, BASH_LINES[1]!, "grep -Fx 'test suite::alpha ... ok' \"$RUNNER_TEMP/other.log\""], {}, 'no checker or grep'],
  ['unpinned PowerShell step', BASH_LINES, { shell: 'pwsh' }, 'unpinned cargo test in PowerShell'],
  ['unpinned PowerShell step with powershell shell', BASH_LINES, { shell: 'powershell' }, 'unpinned cargo test in PowerShell'],
  ['if condition added', BASH_LINES, { if: 'success()' }, 'has an if condition'],
  ['continue-on-error added', BASH_LINES, { 'continue-on-error': true }, 'continue-on-error'],
])('%s produces a problem', (_, lines, overrides, expected) => {
  const problems = bashProblems(lines, overrides);
  expect(problems.some(problem => problem.includes(expected)), problems.join('\n')).toBe(true);
});

const teardownKey = 'rust-windows/windows-smoke/Test Windows CLI teardown descendant identification';
const teardownLines = PINNED_STEPS[teardownKey]!;

test.each<[string, string[]]>([
  ['commented out checker', teardownLines.map(l => l.startsWith(CHECKER) ? `# ${l}` : l)],
  ['removed checker exit check', teardownLines.filter(l => l !== 'if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }')],
  ['moved checker exit check', [...teardownLines.slice(0, 12), 'Write-Output delayed', ...teardownLines.slice(12)]],
  ['missing $result capture', teardownLines.filter(l => l !== '$result = $LASTEXITCODE')],
  ['changed exit $result', teardownLines.map(l => l === 'if ($result -ne 0) { exit $result }' ? 'if ($result -ne 0) { exit 0 }' : l)],
  ['removed cargo command entirely', teardownLines.filter(l => !l.startsWith('cargo test'))],
])('pinned PowerShell teardown step refuses %s', (_, mutated) => {
  const problems = cargoTestProblems({
    jobs: { 'windows-smoke': { steps: [{ name: 'Test Windows CLI teardown descendant identification', run: mutated.join('\n') }] } },
  }, 'rust-windows');
  expect(problems.some(problem => problem.includes('pinned step lines changed')), problems.join('\n')).toBe(true);
});

test('a second unchecked cargo test inside a pinned or unfiltered step is refused', () => {
  const pinnedLines = PINNED_STEPS['rust-windows/windows-smoke/Test provider server descendant custody']!;
  const pinnedProblems = cargoTestProblems({
    jobs: {
      'windows-smoke': {
        steps: [{ name: 'Test provider server descendant custody', run: [...pinnedLines, 'cargo test --locked -p garcon-base --lib other'].join('\n') }],
      },
    },
  }, 'rust-windows');
  expect(pinnedProblems.some(problem => problem.includes('pinned step lines changed'))).toBe(true);

  const unfilteredProblems = cargoTestProblems({
    jobs: {
      'windows-smoke': {
        steps: [{
          name: 'Test the executor',
          run: 'cargo test --locked -p garcon-executor --lib\ncargo test --locked -p garcon-base --lib other | tee "$RUNNER_TEMP/other.log"',
        }],
      },
    },
  }, 'rust-windows');
  expect(unfilteredProblems.some(problem => problem.includes('other.log') && problem.includes('no checker or grep'))).toBe(true);
});

test.each<[string, Record<string, unknown>, string]>([
  ['if condition', { if: 'success()' }, 'has an if condition'],
  ['continue-on-error', { 'continue-on-error': true }, 'continue-on-error'],
])('real teardown step with only %s added fails its own rule', (_, fields, expected) => {
  const problems = cargoTestProblems({
    jobs: {
      'windows-smoke': {
        steps: [{ name: 'Test Windows CLI teardown descendant identification', run: teardownLines.join('\n'), ...fields }],
      },
    },
  }, 'rust-windows');
  expect(problems.filter(problem => !problem.startsWith('table entry did not match'))).toEqual([
    expect.stringContaining(expected),
  ]);
});

const LAUNCHER_TESTS = [
  'platform::tests::preserves_ios_connections_without_enabling_android_or_mobile_switching',
  'platform::tests::ios_main_changes_from_local_launcher_to_the_confined_deployment',
  'platform::tests::desktop_and_disabled_main_never_admit_remote_content',
  'platform::tests::accepts_only_the_local_launcher_routes',
  'platform::tests::configured_dev_origin_follows_tauri_mode_not_rust_profile',
  'platform::tests::configured_dev_origin_keeps_launcher_and_ios_navigation_confined',
  'platform::tests::reserved_launcher_hosts_rejected_on_any_port',
];

const GOOD_LAUNCHER_LINES = [
  'set -eo pipefail',
  `cargo test --locked --manifest-path native/src-tauri/Cargo.toml --config 'profile.test.package.garcon-native.debug-assertions=false' platform::tests | tee "$RUNNER_TEMP/platform-no-debug.log"`,
  `${CHECKER} "$RUNNER_TEMP/platform-no-debug.log" ${LAUNCHER_TESTS.join(' ')}`,
  `cargo test --locked --manifest-path native/src-tauri/Cargo.toml --features tauri/custom-protocol --config 'profile.test.package.garcon-native.debug-assertions=false' platform::tests | tee "$RUNNER_TEMP/platform-custom-protocol.log"`,
  `${CHECKER} "$RUNNER_TEMP/platform-custom-protocol.log" ${LAUNCHER_TESTS.join(' ')}`,
];

function goodLauncherStep(): Step {
  return {
    name: 'Test launcher navigation without debug assertions',
    if: "runner.os == 'Linux'",
    'working-directory': '.',
    run: GOOD_LAUNCHER_LINES.join('\n'),
  };
}

function checkerProblemsForRun(lines: string[], start: number, end: number, runLabel: string): string[] {
  const line = lines[start]!;
  const problems: string[] = [];
  if (!line.includes('--manifest-path native/src-tauri/Cargo.toml')) {
    problems.push(`${runLabel} does not pass --manifest-path native/src-tauri/Cargo.toml`);
  }
  if (!line.includes('profile.test.package.garcon-native.debug-assertions=false')) {
    problems.push(`${runLabel} is missing the debug-assertions=false config`);
  }
  const checkers = lines.slice(start + 1, end).filter(entry => entry.startsWith(CHECKER));
  if (checkers.length !== 1) {
    problems.push(`${runLabel} does not have one checker call`);
    return problems;
  }
  const args = checkers[0]!.split(/\s+/).slice(2).map(unquote);
  const log = cargoLog(line);
  if (!log || args[0] !== log) problems.push(`${runLabel} checker does not read its own log`);
  const got = [...args.slice(1)].sort();
  const expected = [...LAUNCHER_TESTS].sort();
  if (got.length !== expected.length || got.some((name, i) => name !== expected[i])) {
    problems.push(`${runLabel} checker does not require all ${LAUNCHER_TESTS.length} platform tests`);
  }
  return problems;
}

function launcherStepProblems(step: Step | undefined): string[] {
  if (!step || typeof step.run !== 'string') return ['launcher step missing'];
  const problems: string[] = [];
  if (step['working-directory'] !== '.') problems.push('launcher step working-directory is not .');
  const lines = logicalLines(step.run);
  if (!lines.includes('set -eo pipefail')) problems.push('launcher step is missing set -eo pipefail');
  const cargoIndexes = lines.map((line, index) => (line.startsWith('cargo test ') ? index : -1)).filter(index => index >= 0);
  if (cargoIndexes.length !== 2) problems.push('launcher step does not run cargo test twice');
  cargoIndexes.forEach((start, index) => {
    const end = index + 1 < cargoIndexes.length ? cargoIndexes[index + 1]! : lines.length;
    problems.push(...checkerProblemsForRun(lines, start, end, `run ${index + 1}`));
  });
  const logs = cargoIndexes.map(index => cargoLog(lines[index]!));
  if (logs[0] && logs[1] && logs[0] === logs[1]) problems.push('both runs write the same log');
  return problems;
}

function launcherStepOf(workflow: ParsedWorkflow): Step | undefined {
  return workflow.jobs?.['desktop']?.steps?.find(step => step.name === 'Test launcher navigation without debug assertions');
}

function nativeLauncherWorkflowProblems(workflow: ParsedWorkflow): string[] {
  const problems = cargoTestProblems(workflow, 'native-app');
  if (!workflow.on?.push?.paths?.includes('scripts/check-cargo-test-names.ts')) problems.push('push trigger missing checker path');
  if (!workflow.on?.pull_request?.paths?.includes('scripts/check-cargo-test-names.ts')) problems.push('pull_request trigger missing checker path');
  problems.push(...launcherStepProblems(launcherStepOf(workflow)));
  return problems;
}

function workflowWithLauncherStep(step: Step): ParsedWorkflow {
  const native = structuredClone(workflows['native-app']!);
  const steps = native.jobs!['desktop']!.steps!;
  const index = steps.findIndex(entry => entry.name === 'Test launcher navigation without debug assertions');
  if (index >= 0) steps[index] = step;
  else steps.push(step);
  return native;
}

test('native-app requires all launcher navigation tests by name in both runs and triggers on the checker', () => {
  expect(nativeLauncherWorkflowProblems(workflows['native-app']!)).toEqual([]);
  expect(launcherStepProblems(goodLauncherStep())).toEqual([]);
  expect(cargoTestProblems(workflowWithLauncherStep(goodLauncherStep()), 'native-app')).toEqual([]);
  const step = launcherStepOf(workflows['native-app']!)!;
  const lines = logicalLines(step.run as string);
  const cargoLines = lines.filter(line => line.startsWith('cargo test '));
  expect(cargoLines).toHaveLength(2);
  expect(cargoLines[0]).not.toContain('tauri/custom-protocol');
  expect(cargoLines[1]).toContain('tauri/custom-protocol');
});

test('checker names and pipefail guard works on multiline launcher run blocks', () => {
  const multiline = goodLauncherStep();
  const lines = (multiline.run as string).split('\n');
  const i = lines.findIndex(line => line.startsWith(CHECKER));
  const headLine = lines[i]!;
  const names = headLine.split(/\s+/).slice(2);
  lines.splice(i, 1, `${CHECKER} ${names[0]} ` + '\\', ...names.slice(1).map((name, index) => (index < names.length - 2 ? `  ${name} ` + '\\' : `  ${name}`)));
  multiline.run = lines.join('\n');
  expect(launcherStepProblems(multiline)).toEqual([]);
});

test.each<[string, (lines: string[], step: Step) => void]>([
  ['drop a name from run 1', lines => {
    const idx = lines.findIndex(line => line.startsWith(CHECKER));
    const before = lines[idx]!;
    lines[idx] = before.replace(` ${LAUNCHER_TESTS.at(-1)!}`, '');
    expect(lines[idx]).not.toBe(before);
  }],
  ['drop a name from run 2', lines => {
    const indexes = lines.map((line, i) => (line.startsWith(CHECKER) ? i : -1)).filter(i => i >= 0);
    const idx = indexes[1]!;
    const before = lines[idx]!;
    lines[idx] = before.replace(` ${LAUNCHER_TESTS.at(-1)!}`, '');
    expect(lines[idx]).not.toBe(before);
  }],
  ['rename a name in run 1', lines => {
    const idx = lines.findIndex(line => line.startsWith(CHECKER));
    lines[idx] = lines[idx]!.replace('platform::tests::accepts_only_the_local_launcher_routes', 'platform::tests::renamed_launcher_test');
  }],
  ['point run 2 checker at run 1 log', lines => {
    const indexes = lines.map((line, i) => (line.startsWith(CHECKER) ? i : -1)).filter(i => i >= 0);
    const firstLog = lines[indexes[0]!]!.split(/\s+/)[2]!;
    const idx = indexes[1]!;
    lines[idx] = lines[idx]!.replace(/^(\S+\s+\S+\s+)\S+/, `$1${firstLog}`);
  }],
  ['remove working-directory', (lines, step) => { delete step['working-directory']; }],
  ['use relative manifest path', lines => {
    const idx = lines.findIndex(line => line.startsWith('cargo test '));
    lines[idx] = lines[idx]!.replaceAll('--manifest-path native/src-tauri/Cargo.toml', '--manifest-path src-tauri/Cargo.toml');
  }],
  ['remove pipefail', lines => { lines.shift(); }],
  ['drop log from run 1', lines => {
    const idx = lines.findIndex(line => line.startsWith('cargo test '));
    lines[idx] = lines[idx]!.replace(/\s*\|\s*tee\s+"[^"]+"/, '');
  }],
  ['drop log from run 2', lines => {
    const indexes = lines.map((line, i) => (line.startsWith('cargo test ') ? i : -1)).filter(i => i >= 0);
    const idx = indexes[1]!;
    lines[idx] = lines[idx]!.replace(/\s*\|\s*tee\s+"[^"]+"/, '');
  }],
])('launcher step guard refuses: %s', (_, mutate) => {
  const step = goodLauncherStep();
  const lines = (step.run as string).split('\n');
  mutate(lines, step);
  step.run = lines.join('\n');
  expect(launcherStepProblems(step)).not.toEqual([]);
});

test('native-app launcher step with if changed or removed is refused by the workflow guard', () => {
  const wrongIf = workflowWithLauncherStep({ ...goodLauncherStep(), if: "runner.os == 'macOS'" });
  expect(cargoTestProblems(wrongIf, 'native-app').some(p => p.includes('has an if condition'))).toBe(true);
  const noIfStep = goodLauncherStep();
  delete noIfStep.if;
  expect(cargoTestProblems(workflowWithLauncherStep(noIfStep), 'native-app').some(p => p.includes('has an if condition'))).toBe(true);
  expect(cargoTestProblems(workflowWithLauncherStep({ ...goodLauncherStep(), 'continue-on-error': true }), 'native-app').some(p => p.includes('continue-on-error'))).toBe(true);
});

test('native-app push or pull_request path omission is caught by workflow guard', () => {
  for (const trigger of ['push', 'pull_request'] as const) {
    const mutated = structuredClone(workflows['native-app']!);
    mutated.on![trigger]!.paths = (mutated.on![trigger]!.paths ?? []).filter(path => path !== 'scripts/check-cargo-test-names.ts');
    expect(nativeLauncherWorkflowProblems(mutated)).toContain(`${trigger} trigger missing checker path`);
  }
});

test('rust-dist is scanned from the workflows directory and needs no cargo-test table entries', () => {
  expect(Object.keys(workflows)).toContain('rust-dist');
  expect(cargoTestProblems(workflows['rust-dist']!, 'rust-dist')).toEqual([]);
  for (const table of [UNFILTERED, PINNED_STEPS, EXPECTED_STEP_FIELDS]) {
    expect(Object.keys(table).some(key => key.startsWith('rust-dist/'))).toBe(false);
  }
});

function pinnedWorkflowForLabel(label: string): { workflow: ParsedWorkflow; jobName: string } {
  const jobName = label.startsWith('rust-property-exploration') ? 'explore' : 'capture-storage-evidence';
  const steps: Step[] = [];
  for (const key of Object.keys(PINNED_STEPS)) {
    if (!key.startsWith(`${label}/`)) continue;
    steps.push({ name: key.split('/').slice(2).join('/'), run: PINNED_STEPS[key]!.join('\n'), ...(EXPECTED_STEP_FIELDS[key] ?? {}) });
  }
  return { workflow: { jobs: { [jobName]: { steps } } }, jobName };
}

test.each([
  'rust-property-exploration/explore/Build the library tests',
  'rust-property-exploration/explore/Require property tests in every crate that depends on proptest',
  'rust-property-exploration/explore/Run the property tests with fresh random seeds',
  'storage-decision-gate/capture-storage-evidence/Build matched lifecycle capture executables',
  'storage-decision-gate/capture-storage-evidence/Capture native direct SQLite measurements',
  'storage-decision-gate/capture-storage-evidence/Capture direct SQLite measurements on a bind mount',
  'storage-decision-gate/capture-storage-evidence/Measure warm inline history scans',
])('pinned whole step %s rejects run edits and missing step', key => {
  const [label, jobName, ...nameParts] = key.split('/');
  const stepName = nameParts.join('/');
  const { workflow } = pinnedWorkflowForLabel(label!);
  expect(cargoTestProblems(workflow, label!)).toEqual([]);
  const steps = workflow.jobs![jobName!]!.steps!;
  steps.find(step => step.name === stepName)!.run = PINNED_STEPS[key]!.join('\n') + '\necho changed';
  expect(cargoTestProblems(workflow, label!).some(problem => problem.includes('pinned step lines changed'))).toBe(true);
  const missing = pinnedWorkflowForLabel(label!);
  missing.workflow.jobs![jobName!]!.steps = missing.workflow.jobs![jobName!]!.steps!.filter(step => step.name !== stepName);
  expect(cargoTestProblems(missing.workflow, label!)).toEqual([`table entry did not match a step: ${key}`]);
});

test('storage pinned steps refuse changed if, shell or continue-on-error fields', () => {
  const storageKeys = Object.keys(EXPECTED_STEP_FIELDS).filter(key => key.startsWith('storage-decision-gate/'));
  expect(storageKeys).toHaveLength(4);
  for (const key of storageKeys) {
    const label = key.split('/')[0]!;
    const fields = EXPECTED_STEP_FIELDS[key]!;
    const { workflow } = pinnedWorkflowForLabel(label);
    const steps = workflow.jobs![key.split('/')[1]!]!.steps!;
    const target = steps.find(step => step.name === key.split('/').slice(2).join('/'))!;
    target.if = 'inputs.capture == false';
    expect(cargoTestProblems(workflow, label).some(p => p.includes('has an if condition'))).toBe(true);

    const shellMutated = pinnedWorkflowForLabel(label).workflow;
    shellMutated.jobs![key.split('/')[1]!]!.steps!.find(step => step.name === target.name)!.shell = fields.shell === 'pwsh' ? 'bash' : 'pwsh';
    expect(cargoTestProblems(shellMutated, label).some(p => p.includes('shell'))).toBe(true);

    const coeMutated = pinnedWorkflowForLabel(label).workflow;
    coeMutated.jobs![key.split('/')[1]!]!.steps!.find(step => step.name === target.name)!['continue-on-error'] = fields['continue-on-error'] === true ? false : true;
    expect(cargoTestProblems(coeMutated, label).some(p => p.includes('continue-on-error'))).toBe(true);
  }
});

test('expected step fields entry fails when its step disappears from the workflow', () => {
  const problems = cargoTestProblems({ jobs: { desktop: { steps: [] } } }, 'native-app');
  expect(problems).toEqual([
    'table entry did not match a step: native-app/desktop/Test launcher navigation without debug assertions',
  ]);
});

test('readWorkflows reads both .yml and .yaml files from a directory', () => {
  const dir = mkdtempSync(resolve(tmpdir(), 'named-workflows-dir-'));
  try {
    writeFileSync(resolve(dir, 'alpha.yml'), 'name: Alpha\njobs: {}\n');
    writeFileSync(resolve(dir, 'beta.yaml'), 'name: Beta\njobs: {}\n');
    writeFileSync(resolve(dir, 'ignored.txt'), 'not a workflow');
    const loaded = readWorkflows(dir);
    expect(Object.keys(loaded)).toEqual(['alpha', 'beta']);
    expect(loaded['alpha']).toBeDefined();
    expect(loaded['beta']).toBeDefined();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('shell resolution prefers step shell, then job defaults before workflow defaults, then Windows fallback', () => {
  const bashRun = BASH_LINES.join('\n');
  const jobPwsh = {
    defaults: { run: { shell: 'bash' } },
    jobs: { smoke: { 'runs-on': 'ubuntu-latest', defaults: { run: { shell: 'pwsh' } }, steps: [{ name: 'guard', run: bashRun }] } },
  };
  expect(cargoTestProblems(jobPwsh).some(p => p.includes('unpinned cargo test in PowerShell'))).toBe(true);

  const windowsJobBash = {
    jobs: { smoke: { 'runs-on': 'windows-latest', defaults: { run: { shell: 'bash' } }, steps: [{ name: 'guard', run: bashRun }] } },
  };
  expect(cargoTestProblems(windowsJobBash)).toEqual([]);

  const windowsWithoutJobShell = {
    jobs: { smoke: { 'runs-on': 'windows-latest', steps: [{ name: 'guard', run: bashRun }] } },
  };
  expect(cargoTestProblems(windowsWithoutJobShell).some(p => p.includes('unpinned cargo test in PowerShell'))).toBe(true);

  const stepOverridesJob = {
    jobs: {
      smoke: {
        'runs-on': 'windows-latest',
        defaults: { run: { shell: 'pwsh' } },
        steps: [{ name: 'guard', shell: 'bash', run: bashRun }],
      },
    },
  };
  expect(cargoTestProblems(stepOverridesJob)).toEqual([]);
});

test('every pinned step compares its effective shell against expected shell', () => {
  const ignoreUnused = (problems: string[]) => problems.filter(p => !p.startsWith('table entry did not match'));
  const build = (stepFields: Record<string, unknown>, jobDefaults?: { run: { shell: string } }, runsOn = 'windows-latest') =>
    cargoTestProblems({
      jobs: { 'windows-smoke': { 'runs-on': runsOn, ...(jobDefaults ? { defaults: jobDefaults } : {}), steps: [{
        name: 'Test Windows CLI teardown descendant identification',
        run: PINNED_STEPS['rust-windows/windows-smoke/Test Windows CLI teardown descendant identification']!.join('\n'),
        ...stepFields,
      }] } },
    }, 'rust-windows');
  expect(ignoreUnused(build({}))).toEqual([]);
  expect(ignoreUnused(build({ shell: 'bash' }))).not.toEqual([]);
  expect(ignoreUnused(build({}, { run: { shell: 'bash' } }))).not.toEqual([]);
  expect(ignoreUnused(build({ shell: 'bash -l {0}' }))).not.toEqual([]);
  expect(ignoreUnused(cargoTestProblems({ defaults: { run: { shell: 'bash' } }, jobs: { 'windows-smoke': { 'runs-on': 'windows-latest', steps: [{
    name: 'Test Windows CLI teardown descendant identification',
    run: PINNED_STEPS['rust-windows/windows-smoke/Test Windows CLI teardown descendant identification']!.join('\n'),
  }] } } }, 'rust-windows').filter(p => !p.startsWith('table entry did not match')))).not.toEqual([]);
});

test('launcher step guard refuses dropping the debug-assertions config from either run', () => {
  for (const runIndex of [0, 1]) {
    const step = goodLauncherStep();
    const lines = (step.run as string).split('\n');
    const cargoIndexes = lines.map((line, i) => (line.startsWith('cargo test ') ? i : -1)).filter(i => i >= 0);
    const idx = cargoIndexes[runIndex]!;
    lines[idx] = lines[idx]!.replace(" --config 'profile.test.package.garcon-native.debug-assertions=false'", '');
    step.run = lines.join('\n');
    expect(launcherStepProblems(step)).not.toEqual([]);
  }
});

test('changing desktop job default shell to bash -l {0} or exploration job default to pwsh is rejected', () => {
  const nativeDesktopCustom = structuredClone(workflows['native-app']!);
  const desktop = nativeDesktopCustom.jobs!['desktop']!;
  desktop.defaults = { ...desktop.defaults, run: { ...desktop.defaults?.run, shell: 'bash -l {0}' } };
  expect(cargoTestProblems(nativeDesktopCustom, 'native-app').some(p => p.includes('shell is'))).toBe(true);

  const explorationPwsh = structuredClone(workflows['rust-property-exploration']!);
  const explore = explorationPwsh.jobs!['explore']!;
  explore.defaults = { ...explore.defaults, run: { ...explore.defaults?.run, shell: 'pwsh' } };
  expect(cargoTestProblems(explorationPwsh, 'rust-property-exploration').some(p => p.includes('shell is'))).toBe(true);
});

test('readWorkflows rejects files with the same stem apart from extension', () => {
  const dir = mkdtempSync(resolve(tmpdir(), 'named-workflows-dup-'));
  try {
    writeFileSync(resolve(dir, 'native-app.yml'), 'name: One\njobs: {}\n');
    writeFileSync(resolve(dir, 'native-app.yaml'), 'name: Two\njobs: {}\n');
    expect(() => readWorkflows(dir)).toThrow('Duplicate workflow name native-app');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('launcher step refuses dropping -e from set -eo pipefail', () => {
  const step = goodLauncherStep();
  step.run = (step.run as string).replace('set -eo pipefail', 'set -o pipefail');
  expect(launcherStepProblems(step)).not.toEqual([]);
});
