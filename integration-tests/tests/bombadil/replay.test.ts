import { expect, test } from 'bun:test';
import { cpSync, mkdirSync, readFileSync, rmSync, symlinkSync, truncateSync, writeFileSync } from 'node:fs';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { chromium } from 'playwright';

const repoRoot = resolve(import.meta.dir, '../../..');
const scriptPath = join(repoRoot, 'integration-tests/bombadil/replay.ts');
const gitCommit = Bun.spawnSync(['git', 'rev-parse', 'HEAD'], { cwd: repoRoot }).stdout.toString().trim();
const chromeVersion = Bun.spawnSync([chromium.executablePath(), '--version'], {
  cwd: join(repoRoot, 'integration-tests'), stdout: 'pipe',
}).stdout.toString().trim();
const webHash = (JSON.parse(readFileSync(join(repoRoot, 'web/build/.garcon-build-input-hash'), 'utf8')) as { hash: string }).hash;

const ghStub = `#!/usr/bin/env bash
if [ "$2" = "view" ]; then
  if [ "\${GH_VIEW_FAIL:-0}" = "1" ]; then echo "Not Found" >&2; exit 1; fi
  cat "$STUB_DIR/view.json"
  exit 0
fi
if [ "$2" = "download" ]; then
  if [ "\${GH_DOWNLOAD_FAIL:-0}" = "1" ]; then echo "Not Found" >&2; exit 1; fi
  dir=""
  while [ $# -gt 0 ]; do
    if [ "$1" = "--dir" ]; then dir="$2"; shift 2; else shift; fi
  done
  mkdir -p "$dir"
  cp -RP "$DOWNLOAD_SRC/." "$dir/"
  exit 0
fi
exit 1
`;

const bunStub = `#!/usr/bin/env bash
if [ "$1" != "test" ]; then exec "$REAL_BUN" "$@"; fi
if [ ! -f "$BOMBADIL_REPRODUCE/trace.jsonl" ]; then echo "missing BOMBADIL_REPRODUCE trace" >&2; exit 9; fi
if [ "\${CAMPAIGN_PASS:-0}" = "1" ]; then exit 0; fi
mkdir -p "$BOMBADIL_ARTIFACT_DIR"
cp -RP "$REPLAY_SRC/." "$BOMBADIL_ARTIFACT_DIR/"
exit 1
`;

interface Sandbox {
  dir: string; bin: string; download: string; replay: string; viewFile: string;
}

async function withSandbox(run: (sb: Sandbox) => void | Promise<void>): Promise<void> {
  const dir = await mkdtemp(join(tmpdir(), 'bombadil-replay-test-'));
  const sb: Sandbox = { dir, bin: join(dir, 'bin'), download: join(dir, 'download'), replay: join(dir, 'replay-src'), viewFile: join(dir, 'view.json') };
  mkdirSync(sb.bin, { recursive: true });
  writeFileSync(join(sb.bin, 'gh'), ghStub, { mode: 0o755 });
  writeFileSync(join(sb.bin, 'bun'), bunStub, { mode: 0o755 });
  writeView(sb);
  writeDownload(sb);
  writeReplay(sb);
  try { await run(sb); } finally { await rm(dir, { recursive: true, force: true }); }
}

function writeView(sb: Sandbox, overrides: Record<string, unknown> = {}): void {
  writeFileSync(sb.viewFile, JSON.stringify({ workflowName: 'Bombadil Exploration', headSha: gitCommit, ...overrides }));
}

function manifest(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  const exitCode = overrides.exitCode ?? 2;
  const summary = 'summary' in overrides ? overrides.summary
    : exitCode === 2 ? { violations: 1, violatedNames: ['invariants'] } : { violations: 0, violatedNames: [] };
  return {
    garconRevision: gitCommit, bombadilVersion: '0.7.10', chromeVersion, instrument: false, viewport: [1440, 900],
    exitCode, canceled: false, failure: 'Bombadil exited 2', ...overrides, summary,
  };
}

function traceText(prop?: string): string {
  const lines = [];
  for (let i = 0; i < 4; i++) {
    lines.push(JSON.stringify({
      timestamp: 1000 + i * 100, action: i === 0 ? null : 'Wait', state: { url: 'http://127.0.0.1/chat' },
      snapshots: [], violations: prop && i === 3 ? [{ name: prop, violation: {} }] : [],
    }));
  }
  return `${lines.join('\n')}\n`;
}

function writeDownload(sb: Sandbox, mo: Record<string, unknown> = {}, fo: Record<string, unknown> = {}, trace?: string, campaign = 'navigation'): string {
  const dir = join(sb.download, 'local', `${campaign}-abc123`);
  rmSync(join(sb.download, 'local'), { recursive: true, force: true });
  mkdirSync(join(dir, 'trace'), { recursive: true });
  writeFileSync(join(dir, 'run.json'), JSON.stringify(manifest(mo)));
  writeFileSync(join(dir, 'fixture.json'), JSON.stringify({
    campaign, backend: 'local', recipe: { turnsPerChat: 8 }, webBuild: { hash: webHash }, ...fo,
  }));
  writeFileSync(join(dir, 'trace/trace.jsonl'), trace ?? traceText('invariants'));
  return dir;
}

function writeReplay(sb: Sandbox, mo: Record<string, unknown> = {}, name = 'navigation-replay1'): void {
  const dir = join(sb.replay, name);
  rmSync(sb.replay, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'run.json'), JSON.stringify(manifest(mo)));
}

function runCli(sb: Sandbox, env: Record<string, string> = {}, extraArgs: string[] = []) {
  const args = extraArgs.length ? extraArgs : ['--run', '123', '--backend', 'local', '--campaign', 'navigation'];
  const res = Bun.spawnSync([process.execPath, scriptPath, ...args], {
    cwd: repoRoot,
    env: {
      ...process.env, PATH: `${sb.bin}:${process.env.PATH ?? ''}`, STUB_DIR: sb.dir,
      DOWNLOAD_SRC: sb.download, REPLAY_SRC: sb.replay, REAL_BUN: process.execPath, ...env,
    },
    stdout: 'pipe', stderr: 'pipe',
  });
  const out = res.stdout.toString();
  return { code: res.exitCode, out, last: out.trim().split('\n').at(-1) };
}
test('reproduced covers property violations, unfinished workflows and campaign assertions', async () => {
  await withSandbox(sb => {
    expect(runCli(sb).last).toBe('Outcome: reproduced');
    expect(runCli(sb).code).toBe(1);
    const unfinished = manifest({ exitCode: 0, failure: 'Bombadil did not complete the required workflow', summary: { violations: 0, violatedNames: [] } });
    writeDownload(sb, unfinished, {}, traceText());
    writeReplay(sb, { exitCode: 0, failure: 'Bombadil did not complete the required workflow', summary: { violations: 0, violatedNames: [] } });
    expect(runCli(sb).last).toBe('Outcome: reproduced');
    writeDownload(sb, { exitCode: 0, failure: undefined }, {}, traceText());
    writeReplay(sb, { exitCode: 0, failure: undefined });
    expect(runCli(sb).last).toBe('Outcome: reproduced');
  });
});
test('diverged covers passing replays, different categories and different properties and never counts as fixed', async () => {
  await withSandbox(sb => {
    const passing = runCli(sb, { CAMPAIGN_PASS: '1' });
    expect(passing.last).toBe('Outcome: diverged');
    expect(passing.code).toBe(2);
    writeReplay(sb, { exitCode: 0, failure: 'Bombadil did not complete the required workflow' });
    writeDownload(sb, { exitCode: 2, failure: 'Bombadil exited 2' }, {}, traceText('invariants'));
    expect(runCli(sb).last).toBe('Outcome: diverged');
    writeReplay(sb, { summary: { violations: 1, violatedNames: ['otherProperty'] } });
    expect(runCli(sb).last).toBe('Outcome: diverged');
  });
});
test('runner-only covers failures outside violation, unfinished and assertion and expired covers missing artifacts', async () => {
  await withSandbox(sb => {
    writeDownload(sb, { exitCode: 1, failure: 'Bombadil failed to apply action' }, {}, traceText());
    expect(runCli(sb).last).toBe('Outcome: runner-only');
    writeDownload(sb, { exitCode: 1, canceled: true, failure: 'Bombadil canceled or exceeded the outer deadline' }, {}, traceText());
    expect(runCli(sb).last).toBe('Outcome: runner-only');
    expect(runCli(sb, { GH_DOWNLOAD_FAIL: '1' }).last).toBe('Outcome: expired');
    expect(runCli(sb, { GH_VIEW_FAIL: '1' }).last).toBe('Outcome: expired');
    expect(runCli(sb, { GH_DOWNLOAD_FAIL: '1' }).code).toBe(4);
  });
});
test('incompatible covers wrong workflow and commit, version or build differences', async () => {
  await withSandbox(sb => {
    writeView(sb, { workflowName: 'Other Workflow' });
    expect(runCli(sb).last).toBe('Outcome: incompatible');
    writeView(sb, { headSha: 'e'.repeat(40) });
    expect(runCli(sb).last).toBe('Outcome: incompatible');
    writeView(sb);
    for (const mo of [{ garconRevision: '0'.repeat(40) }, { bombadilVersion: '9.9.9' }, { chromeVersion: 'Other Chrome' }]) {
      writeDownload(sb, mo);
      expect(runCli(sb).last).toBe('Outcome: incompatible');
      expect(runCli(sb).code).toBe(3);
    }
    writeDownload(sb, {}, { webBuild: { hash: 'other-hash' } });
    expect(runCli(sb).last).toBe('Outcome: incompatible');
  });
});
test('incompatible rejects missing, malformed, symlinked and oversized files', async () => {
  await withSandbox(async sb => {
    writeDownload(sb, {}, {}, '{"broken');
    expect(runCli(sb).last).toBe('Outcome: incompatible');
    const runDir = writeDownload(sb);
    rmSync(join(runDir, 'fixture.json'));
    expect(runCli(sb).last).toBe('Outcome: incompatible');
    const linked = writeDownload(sb);
    const target = join(sb.dir, 'real-trace.jsonl');
    writeFileSync(target, traceText('invariants'));
    rmSync(join(linked, 'trace/trace.jsonl'));
    symlinkSync(target, join(linked, 'trace/trace.jsonl'));
    expect(runCli(sb).last).toBe('Outcome: incompatible');
    const bigDir = writeDownload(sb);
    truncateSync(join(bigDir, 'trace/trace.jsonl'), 65 * 1024 * 1024);
    expect(runCli(sb).last).toBe('Outcome: incompatible');
  });
});

test('campaign selection matches instrument mode and active case and bad args fail cleanly', async () => {
  await withSandbox(sb => {
    writeDownload(sb, { instrument: true }, {}, traceText('invariants'), 'navigation');
    writeReplay(sb, { instrument: true });
    expect(runCli(sb, {}, ['--run', '123', '--backend', 'local', '--campaign', 'navigation', '--instrument']).last).toBe('Outcome: reproduced');
    writeDownload(sb, {}, {}, traceText('invariants'), 'active');
    writeReplay(sb, {}, 'active-replay1');
    const active = ['--run', '123', '--backend', 'local', '--campaign', 'active'];
    expect(runCli(sb, {}, active).last).toBe('Outcome: reproduced');
    const phone = join(sb.download, 'local/active-zyx987');
    cpSync(join(sb.download, 'local/active-abc123'), phone, { recursive: true });
    writeFileSync(join(phone, 'run.json'), JSON.stringify(manifest({ viewport: [390, 844] })));
    const both = runCli(sb, {}, active);
    expect(both.out).toContain('Recorded failures: 2, replaying the one at 1440x900');
    expect(both.last).toBe('Outcome: reproduced');
    expect(runCli(sb, {}, ['--run', '1; rm -rf /', '--backend', 'local', '--campaign', 'navigation']).last).toBe('Outcome: incompatible');
  });
});
