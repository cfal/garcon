import { expect, test } from 'bun:test';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import {
  appendCampaignSummaryRecord, buildCampaignSummary, formatCampaignSummarySection, readCampaignSummaryRecords,
} from '../../bombadil/summary.js';
import { DESKTOP_VIEWPORT } from '../../bombadil/campaign-catalog.js';
import { readTrace, requireCoverage, type TraceSummary } from '../../bombadil/trace.js';
import { runBombadilCampaign } from '../../support/bombadil-fixture.js';
import { throwingRejectionOf } from '../../support/promise-assertions.js';

const summaryScript = resolve(import.meta.dir, '../../bombadil/summary.ts');

function entry(timestamp: number, hashPrevious: number | null, hashCurrent: number, action: unknown, complete = true, violations: unknown[] = []) {
  return JSON.stringify({
    timestamp,
    action,
    state: { url: 'http://127.0.0.1:1234/chat/a', hash_previous: hashPrevious, hash_current: hashCurrent },
    snapshots: [{ name: 'observed', value: { kind: 'garcon-bombadil-v1', complete } }],
    violations,
  });
}

test('readTrace summarizes action kinds, distinct transitions, gaps and violations', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'bombadil-summary-trace-'));
  try {
    const path = join(directory, 'trace.jsonl');
    const lines = [
      entry(1_000_000, null, 1, null),
      entry(1_050_000, 1, 2, 'Wait'),
      entry(1_100_000, 2, 1, 'Wait'),
      entry(1_150_000, 1, 2, 'Wait'),
      entry(1_200_000, 2, 3, { Custom: { name: 'garcon-explore', arguments: ['scroll'] } }),
      entry(1_250_000, 3, 4, { Click: { fingerprint: { tag: 'button' }, point: { x: 1, y: 2 } } }),
    ];
    await writeFile(path, `${lines.join('\n')}\n`);
    const summary = await readTrace(path);
    expect(summary.states).toBe(6);
    expect(summary.actions).toBe(5);
    expect(summary.actionsByKind).toEqual({ Wait: 3, 'custom:garcon-explore': 1, Click: 1 });
    expect(summary.distinctTransitions).toBe(4);
    expect(summary.violations).toBe(0);
    expect(summary.maxCaptureGapMs).toBe(50);
    expect(() => requireCoverage(summary)).not.toThrow();

    const violated = await (async () => {
      await writeFile(path, `${lines.slice(0, 5).join('\n')}\n${entry(1_300_000, 3, 5, 'Wait', true, [{ name: 'p', violation: {} }])}\n`);
      return readTrace(path);
    })();
    expect(violated.violations).toBe(1);
    expect(() => requireCoverage(violated)).toThrow('violations');

    await writeFile(path, `${lines.join('\n')}\n${JSON.stringify({ timestamp: 2, action: 7, state: { url: 'u' }, snapshots: [], violations: [] })}\n`);
    const malformedError = await throwingRejectionOf(readTrace(path));
    expect(malformedError).toThrow('Invalid Bombadil 0.7.10 trace entry');
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

function sampleSummary(overrides: Partial<TraceSummary> = {}): TraceSummary {
  return {
    states: 120, actions: 119, actionsByKind: { 'custom:garcon-explore': 30, Click: 20, Wait: 69 },
    distinctTransitions: 75, violations: 0, maxCaptureGapMs: 123.6,
    observations: [{ kind: 'garcon-bombadil-v1', complete: true }], ...overrides,
  };
}

test('campaign summary records and markdown stay bounded and escape cells', () => {
  const manyKinds = Object.fromEntries(Array.from({ length: 20 }, (_, i) => [`kind-${i}`, 20 - i]));
  const passed = buildCampaignSummary({
    backend: 'local', campaign: 'navigation', instrument: false, viewport: DESKTOP_VIEWPORT, durationMs: 35_123.4,
    summary: sampleSummary({ actionsByKind: manyKinds }),
  });
  expect(passed).toMatchObject({
    backend: 'local', campaign: 'navigation', instrument: false, viewport: '1440x900', states: 120, actions: 119,
    distinctTransitions: 75, violations: 0, maxCaptureGapMs: 124, complete: true, durationMs: 35_123, result: 'passed',
  });

  const failed = buildCampaignSummary({
    backend: 'remote-executor-dials', campaign: 'queue', instrument: true, viewport: DESKTOP_VIEWPORT, durationMs: 12_000,
    summary: sampleSummary({ violations: 2, observations: [{ complete: false }] }),
    failure: `Bombadil exited 2 | with pipe\nsecond line ${'x'.repeat(5000)}`,
  });
  expect(failed.result).toBe('failed');
  expect(failed.violations).toBe(2);
  expect(failed.complete).toBe(false);
  expect(failed.failure?.length).toBeLessThanOrEqual(400);

  const preTraceFailure = buildCampaignSummary({
    backend: 'local', campaign: 'submission', instrument: false, viewport: DESKTOP_VIEWPORT, durationMs: 50, failure: 'seed failed',
  });
  expect(preTraceFailure).toMatchObject({ states: null, actions: null, distinctTransitions: null, complete: null, result: 'failed' });

  const markdown = formatCampaignSummarySection([passed, failed, preTraceFailure], 'Bombadil campaigns (local)');
  const rows = markdown.split('\n').filter(line => line.startsWith('| '));
  expect(rows).toHaveLength(2 + 3);
  for (const row of rows) {
    expect(row.length).toBeLessThan(1500);
  }
  const dataRows = rows.slice(2);
  for (const row of dataRows) {
    expect(row.replaceAll('\\|', '').split('|')).toHaveLength(15);
  }
  expect(dataRows[0]).toContain('+12 more');
  expect(markdown).toContain('Failed campaigns:');
  expect(markdown).not.toContain('second line\n');

  const oversized = Array.from({ length: 100 }, (_, i) => buildCampaignSummary({
    backend: 'local', campaign: `c${i}`, instrument: false, viewport: DESKTOP_VIEWPORT, durationMs: 100, summary: sampleSummary(),
  }));
  const capped = formatCampaignSummarySection(oversized, 'Title');
  expect(capped.split('\n').filter(line => line.startsWith('| '))).toHaveLength(2 + 64);
  expect(capped).toContain('Showing first 64 of 100 campaigns');
});

test('summary JSONL persistence and CLI write to GITHUB_STEP_SUMMARY or stdout', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'bombadil-summary-cli-'));
  try {
    const jsonl = join(directory, 'nested', 'summary.jsonl');
    expect(readCampaignSummaryRecords(jsonl)).toEqual([]);
    const one = buildCampaignSummary({
      backend: 'local', campaign: 'navigation', instrument: false, viewport: DESKTOP_VIEWPORT, durationMs: 34_000, summary: sampleSummary(),
    });
    appendCampaignSummaryRecord(jsonl, one);
    appendCampaignSummaryRecord(jsonl, buildCampaignSummary({
      backend: 'local', campaign: 'queue', instrument: true, viewport: DESKTOP_VIEWPORT, durationMs: 61_000,
      summary: sampleSummary({ violations: 1 }), failure: 'Bombadil exited 2',
    }));
    const raw = await readFile(jsonl, 'utf8');
    await writeFile(jsonl, `${raw}not json\n`);
    const records = readCampaignSummaryRecords(jsonl);
    expect(records).toHaveLength(2);

    const target = join(directory, 'step-summary.md');
    const script = summaryScript;
    const withTarget = Bun.spawnSync([process.execPath, script], {
      env: { ...process.env, BOMBADIL_SUMMARY_FILE: jsonl, BOMBADIL_SUMMARY_TITLE: 'Bombadil campaigns (local)', GITHUB_STEP_SUMMARY: target },
      stdout: 'pipe', stderr: 'pipe',
    });
    expect(withTarget.exitCode).toBe(0);
    const written = await readFile(target, 'utf8');
    expect(written).toContain('### Bombadil campaigns (local)');
    expect(written).toContain('| local | navigation | 1440x900 | no | 120 | 119 |');
    expect(written).toContain('Failed campaigns:');

    const toStdout = Bun.spawnSync([process.execPath, script], {
      env: { PATH: process.env.PATH ?? '', BOMBADIL_SUMMARY_FILE: join(directory, 'absent.jsonl'), BOMBADIL_SUMMARY_TITLE: 'Empty backend' },
      stdout: 'pipe', stderr: 'pipe',
    });
    expect(toStdout.exitCode).toBe(0);
    expect(toStdout.stdout.toString()).toContain('No campaign summaries were recorded.');
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('failed campaigns report parsed summary counts and missing summaries render n/a', () => {
  const failingTrace = sampleSummary({
    states: 43, actions: 42, violations: 1,
    observations: [{ complete: true }], distinctTransitions: null,
  });
  const withTrace = buildCampaignSummary({
    backend: 'local', campaign: 'navigation', instrument: false, viewport: DESKTOP_VIEWPORT, durationMs: 4_000,
    summary: failingTrace, failure: 'Bombadil exited 2',
  });
  const withoutTrace = buildCampaignSummary({
    backend: 'local', campaign: 'navigation', instrument: false, viewport: DESKTOP_VIEWPORT, durationMs: 4_000,
    failure: 'Bombadil canceled or exceeded the outer deadline',
  });
  const markdown = formatCampaignSummarySection([withTrace, withoutTrace], 'summary');
  const rows = markdown.split('\n').filter(line => line.startsWith('| ')).slice(2);
  expect(rows[0]).toBe('| local | navigation | 1440x900 | no | 43 | 42 | Wait=69, custom:garcon-explore=30, Click=20 | n/a | 1 | 124 | yes | 4.0s | failed |');
  expect(rows[1]).toBe('| local | navigation | 1440x900 | no | n/a | n/a | n/a | n/a | n/a | n/a | n/a | 4.0s | failed |');
});

test('distinct transitions use observed stage and chat when state hashes are null or n/a otherwise', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'bombadil-transitions-'));
  try {
    const makeLine = (i: number, stage: number, chatId: string | undefined, hash?: number) => JSON.stringify({
      timestamp: 1_000_000 + i * 10_000,
      action: i === 0 ? null : 'Wait',
      state: { url: 'http://127.0.0.1/chat', hash_previous: null, hash_current: hash ?? null },
      snapshots: [{ value: chatId === undefined
        ? { kind: 'garcon-bombadil-v1', complete: false }
        : { kind: 'garcon-bombadil-v1', stage, chatId, complete: false } }],
      violations: [],
    });
    const path = join(directory, 'trace.jsonl');
    const stageLines = [
      makeLine(0, 0, 'a'), makeLine(1, 1, 'a'), makeLine(2, 1, 'b'),
      makeLine(3, 2, 'b'), makeLine(4, 1, 'a'), makeLine(5, 1, 'b'),
    ];
    await writeFile(path, `${stageLines.join('\n')}\n`);
    const fallback = await readTrace(path);
    expect(fallback.actionsByKind).toEqual({ Wait: 5 });
    expect(fallback.distinctTransitions).toBe(4);

    await writeFile(path, `${makeLine(0, 0, undefined)}\n${makeLine(1, 1, undefined)}\n`);
    const unkeyable = await readTrace(path);
    expect(unkeyable.distinctTransitions).toBeNull();
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('a failed campaign records what its trace contained', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'bombadil-failed-campaign-'));
  const settings = { BOMBADIL_SUMMARY_FILE: join(directory, 'summary.jsonl'), BOMBADIL_ARTIFACT_DIR: join(directory, 'artifacts') };
  const previous = Object.keys(settings).map(name => [name, process.env[name]] as const);
  Object.assign(process.env, settings);
  try {
    const failure = await throwingRejectionOf(runBombadilCampaign({ campaign: 'navigation', seconds: 2 }));
    expect(failure).toThrow('required workflow');
    const [record, ...others] = readCampaignSummaryRecords(settings.BOMBADIL_SUMMARY_FILE);
    expect(others).toEqual([]);
    expect(record).toMatchObject({ campaign: 'navigation', viewport: '1440x900', result: 'failed', complete: false });
    expect(record!.states).toBeGreaterThan(0);
  } finally {
    for (const [name, value] of previous) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
    await rm(directory, { recursive: true, force: true });
  }
}, 120_000);
