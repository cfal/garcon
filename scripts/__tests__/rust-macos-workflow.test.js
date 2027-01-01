import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

const read = path => readFileSync(resolve(import.meta.dir, '../..', path), 'utf8');
const source = read('.github/workflows/rust-macos.yml');
const workflow = Bun.YAML.parse(source);
const job = workflow.jobs['macos-smoke'];
const stepNamed = name => job.steps.find(step => step.name === name);

test('macOS smoke runs on hosted arm64 for pull requests and main without write access or secrets', () => {
  expect(workflow.on).toEqual({ push: { branches: ['main'] }, pull_request: null });
  expect(workflow.permissions).toEqual({ contents: 'read' });
  expect(Object.keys(workflow.jobs)).toEqual(['plan', 'macos-smoke']);
  expect(job['runs-on']).toBe('macos-15');
  expect(job.strategy).toBeUndefined();
  expect(job.permissions).toBeUndefined();
  expect(job.needs).toBe('plan');
  expect(job.if).toBe("${{ !cancelled() && (needs.plan.result != 'success' || needs.plan.outputs.macos_smoke != 'false') }}");
  expect(job['continue-on-error']).toBeUndefined();
  expect(source).not.toMatch(/\bsecrets\s*(?:\.|\[)/i);
  expect(source).not.toMatch(/\bgithub\s*(?:\.\s*token\b|\[\s*['"]token['"]\s*\])/i);
  expect(stepNamed('Record runner and start time').run).toContain('test "$(uname -m)" = arm64');
  for (const step of job.steps) expect(step.run ?? '').not.toContain('${{');

  const actions = job.steps.filter(step => step.uses);
  expect(actions.some(step => step.uses.startsWith('actions/upload-artifact@'))).toBe(false);
  expect(actions.map(step => step.uses.split('@')[0])).toEqual([
    'actions/checkout',
    'oven-sh/setup-bun',
    'dtolnay/rust-toolchain',
    'Swatinem/rust-cache',
  ]);
  for (const step of actions) expect(step.uses).toMatch(/^[^@]+@[0-9a-f]{40}$/);
  for (const step of actions.filter(step => step.uses.startsWith('actions/checkout@'))) {
    expect(step.with['persist-credentials']).toBe(false);
  }
  const cache = actions.find(step => step.uses.startsWith('Swatinem/rust-cache@'));
  expect(cache.id).toBe('rust-cache');
  expect(cache.with?.['shared-key']).toBeUndefined();
});

test('macOS smoke requires the Unix endpoint cases, exact-count account check, and both process smokes', () => {
  expect(job.defaults.run.shell).toBe('bash');
  for (const step of job.steps.filter(step => step.name !== 'Report cache and elapsed time')) {
    expect(step.if).toBeUndefined();
    expect(step['continue-on-error']).toBeUndefined();
    expect(step.permissions).toBeUndefined();
  }
  const endpoint = stepNamed('Test the local IPC endpoint');
  expect(endpoint.run).toContain('cargo test --locked -p garcon-ipc --lib -- --show-output');
  expect(endpoint.run).toContain('| tee "$log"');
  for (const title of ['both_roles_count_encoded_bytes_including_the_leaf', 'peer_close_before_credential_check']) {
    expect(endpoint.run).toContain(`grep -Fx 'test unix::tests::${title} ... ok' "$log"`);
  }
  expect(stepNamed('Test local CLI IPC with two macOS accounts').run).toBe('/bin/bash scripts/test-unix-ipc-accounts.sh');
  const launcher = read('scripts/test-unix-ipc-accounts.sh');
  expect(launcher).toMatch(/^set -euo pipefail$/m);
  expect(launcher).toMatch(/^sudo -n \/usr\/bin\/env\b/m);
  expect(launcher).toContain('--exact unix::tests::accounts::real_accounts_and_namespace --ignored --nocapture');
  expect(launcher).toContain("grep -q '^test result: ok\\. 1 passed; 0 failed; 0 ignored;' \"$log\"");

  expect(stepNamed('Test the shared contract library').run).toBe('cargo test --locked -p garcon-contract --lib');
  expect(stepNamed('Build the native CLI, controller, and executor').run).toBe('cargo build --locked -p garcon-cli -p garcon-controller -p garcon-executor');
  expect(stepNamed('Exercise the installed worker with a remote executor').run).toBe('bun scripts/smoke-rust-processes.js target/debug');
  const client = stepNamed('Exercise the native CLI with controller and worker');
  const controller = stepNamed('Exercise controller IPC and public browser isolation');
  expect(client.run).toBe('bun crates/garcon-cli/tests/oracles/ipc-client.ts target/debug/garcon-cli');
  expect(controller.run).toBe('bun crates/garcon-cli/tests/oracles/ipc-controller-smoke.ts target/debug/garcon-controller target/debug/garcon-cli');
  for (const step of [endpoint, client, controller]) expect(step.env.TMPDIR).toBe('/tmp');
});

test('macOS smoke runs the scheduled-prompt backup lookup order case by exact name and count', () => {
  expect(stepNamed('Test the scheduled-prompt backup lookup order').run?.trimEnd()).toBe(String.raw`log="$RUNNER_TEMP/scheduled-backup-lookup.log"
cargo test --locked -p garcon-stores --features test-support --lib scheduled_prompts::store::tests::backup_lookup_ | tee "$log"
grep -Fx 'test scheduled_prompts::store::tests::backup_lookup_prefers_utf16_order_over_utf8_byte_order ... ok' "$log"
grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"`);
});
