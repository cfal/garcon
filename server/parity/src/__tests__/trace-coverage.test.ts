import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { parseJunit } from '../../compare-junit.js';
import { PROJECTION_VERSION } from '../chat-order.js';
import { loadSuiteTraces } from '../suite-trace-check.js';
import { suitesThatRan, traceCoverageGaps } from '../trace-coverage.js';
import { readTraces, writeTraces, type Traces } from '../traces.js';
import type { Json } from '../wildcard.js';

const traced = 'integration-tests/tests/server/traced.test.ts';
const untraced = 'integration-tests/tests/server/untraced.test.ts';
const idle = 'integration-tests/tests/server/idle.test.ts';
const golden = { projection: PROJECTION_VERSION, broadcasts: {}, chatOrder: {}, receiveOrder: {}, replyPayloads: {} };

const pi = 'integration-tests/tests/server/pi-scripted-model.test.ts';
const staleGolden = { ...golden, projection: PROJECTION_VERSION - 1 };
const defaultGoldens: Traces = new Map<string, Record<string, Json>>([
  [traced, { 'golden and captured': golden, 'golden not captured': golden }],
  [idle, { 'golden in a suite that did not run': golden }],
]);
type Capture = (suite: string, titles: string[], value?: Json, group?: string) => Promise<void>;

async function withRepository(run: (root: string, capture: Capture) => Promise<void>, goldens = defaultGoldens) {
  const root = await mkdtemp(join(tmpdir(), 'garcon-trace-coverage-'));
  try {
    await writeTraces(join(root, 'server/parity/suite-traces/local'), goldens);
    await writeFile(join(root, 'server/parity/known-differences.json'), '[]');
    await writeFile(join(root, 'server/parity/search-rebuild-progress.json'), '[]');
    await writeFile(join(root, 'server/parity/suite-trace-regressions.json'), '{"lanes":{}}');
    await writeFile(join(root, 'server/parity/trace-unstable.json'), JSON.stringify([
      { lane: 'local', suite: traced, test: 'declared unstable', path: '$.broadcasts', reason: 'Synthetic original race.' },
    ]));
    const capture: Capture = async (suite, titles, value = { type: 'settings-changed' }, group = '[null,"settings-changed"]') => {
      const file = join(root, 'capture', `${suite}.jsonl`);
      await mkdir(dirname(file), { recursive: true });
      await writeFile(file, titles.map((name, order) => JSON.stringify({ test: name, order, stream: 'broadcasts', group, socket: 1, value }))
        .join('\n') + '\n');
    };
    await run(root, capture);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

test('reports a captured title with neither golden nor declaration and a golden title that was not captured', async () => {
  await withRepository(async (root, capture) => {
    await capture(traced, ['golden and captured', 'declared unstable', 'neither golden nor declaration']);
    await capture(untraced, ['in a suite the lane does not trace']);
    const fixtures = await loadSuiteTraces(root, 'local');
    const captured = await readTraces(join(root, 'capture'), 'jsonl', true, { restartMetadataRefresh: 0 }, 'original');
    const gaps = traceCoverageGaps(fixtures, captured, new Set([traced, untraced]));
    expect(gaps).toEqual([
      { suite: traced, test: 'golden not captured', gap: 'golden not captured' },
      { suite: traced, test: 'neither golden nor declaration', gap: 'captured without a golden or declaration' },
    ]);
  });
});

test('a suite that ran without capturing anything misses every golden title, and one that did not run misses none', async () => {
  await withRepository(async (root) => {
    const fixtures = await loadSuiteTraces(root, 'local');
    const gaps = traceCoverageGaps(fixtures, new Map(), new Set([traced]));
    expect(gaps.map(gap => gap.test).sort()).toEqual(['golden and captured', 'golden not captured']);
    expect(gaps.every(gap => gap.gap === 'golden not captured')).toBe(true);
  });
});

test('an original-only title without a strict golden is not a gap, as in a suites run', async () => {
  await withRepository(async (root, capture) => {
    await capture(traced, ['golden and captured', 'golden not captured', 'original only']);
    const fixtures = await loadSuiteTraces(root, 'local');
    const captured = await readTraces(join(root, 'capture'), 'jsonl', true, { restartMetadataRefresh: 0 }, 'original');
    const originalOnly = new Map([['tests/server/traced.test.ts', [{
      file: 'tests/server/traced.test.ts', name: 'original only', reason: 'Synthetic.', nativeCounterpart: 'docs/rust/README.md',
    }]]]);
    expect(traceCoverageGaps(fixtures, captured, new Set([traced]), originalOnly)).toEqual([]);
    expect(traceCoverageGaps(fixtures, captured, new Set([traced]))).toEqual([
      { suite: traced, test: 'original only', gap: 'captured without a golden or declaration' },
    ]);
  });
});

test('a suite ran only if JUnit reports at least one test that was not skipped', () => {
  const report = parseJunit(`<testsuites>
    <testcase name="runs" classname="" file="tests/server/traced.test.ts" />
    <testcase name="skipped" classname="" file="tests/server/traced.test.ts"><skipped /></testcase>
    <testcase name="fails" classname="" file="tests/server/untraced.test.ts"><failure message="no" /></testcase>
    <testcase name="skipped" classname="" file="tests/server/idle.test.ts"><skipped /></testcase>
  </testsuites>`);
  expect([...suitesThatRan(report)].sort()).toEqual([traced, untraced]);
});

const readCapture = (root: string) => readTraces(join(root, 'capture'), 'jsonl', true, { restartMetadataRefresh: 0 }, 'original');

test('a stale golden still requires its title to be captured', async () => {
  const goldens: Traces = new Map<string, Record<string, Json>>([[traced, { 'stale and captured': staleGolden, 'stale and absent': staleGolden }]]);
  await withRepository(async (root, capture) => {
    await capture(traced, ['stale and captured']);
    const gaps = traceCoverageGaps(await loadSuiteTraces(root, 'local'), await readCapture(root), new Set([traced]));
    expect(gaps).toEqual([{ suite: traced, test: 'stale and absent', gap: 'golden not captured' }]);
  }, goldens);
});

test('an unmatched Pi title is a gap even when its compaction estimate is malformed', async () => {
  const goldens: Traces = new Map<string, Record<string, Json>>([[pi, { 'recorded Pi title': golden }]]);
  await withRepository(async (root, capture) => {
    await capture(pi, ['recorded Pi title', 'new Pi title'], {
      type: 'chat-messages', chatId: '{{chatId1}}', messages: [{ message: { type: 'compaction' } }],
    }, '["{{chatId1}}","chat-messages"]');
    const gaps = traceCoverageGaps(await loadSuiteTraces(root, 'local'), await readCapture(root), new Set([pi]));
    expect(gaps).toEqual([{ suite: pi, test: 'new Pi title', gap: 'captured without a golden or declaration' }]);
  }, goldens);
});
