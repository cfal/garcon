import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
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
};

type ParsedWorkflow = {
  defaults?: { run?: { shell?: string } };
  jobs?: Record<string, { 'runs-on'?: string; steps?: Step[] }>;
};

const workflows: Record<string, ParsedWorkflow> = Object.fromEntries(
  ['rust-parity', 'rust-windows', 'rust-macos'].map(name => [
    name,
    Bun.YAML.parse(readFileSync(resolve(root, `.github/workflows/${name}.yml`), 'utf8')) as ParsedWorkflow,
  ]),
);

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
    'cargo test --locked -p garcon-agent-opencode --lib server_instance::tests::disconnect_preserves_the_shared_service -- --exact >"$log" 2>&1 || { cat "$log"; exit 1; }',
    'cat "$log"',
    "grep -Fxq 'test server_instance::tests::disconnect_preserves_the_shared_service ... ok' \"$log\"",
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

      if (typeof step.name !== 'string' || !step.name) problems.push(`${stepLabel}: unnamed step runs cargo test`);
      if (step.if !== undefined) problems.push(`${stepLabel}: cargo test step has an if condition`);
      if (step['continue-on-error'] !== undefined) problems.push(`${stepLabel}: cargo test step has continue-on-error`);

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
      const shell = step.shell ?? parsed.defaults?.run?.shell ?? (job['runs-on']?.startsWith('windows') ? 'pwsh' : 'bash');
      const isPowerShell = shell === 'pwsh' || shell === 'powershell';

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
    for (const key of [...Object.keys(UNFILTERED), ...Object.keys(PINNED_STEPS)]) {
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
  for (const name of ['rust-parity', 'rust-windows', 'rust-macos']) {
    expect(cargoTestProblems(workflows[name]!, name), name).toEqual([]);
  }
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
