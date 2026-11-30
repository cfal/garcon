import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { readKnownDifferences, type KnownDifference } from './known-differences.js';
import type { Lane } from './suite-lanes.js';
import { broadcastExclusions, isUnstableOriginal, readTraceExclusions, type TraceExclusion } from './trace-unstable.js';
import { assertNoUnstableOriginalGoldens, compareTraces, readTraces, type TraceDifference, type Traces } from './traces.js';
import { isObject, parseJsonPath, type Json } from './wildcard.js';

type TraceRegression = Pick<TraceDifference, 'suite' | 'test'> & Pick<TraceDifference['difference'], 'path' | 'expected' | 'actual'> & {
  intermittent?: boolean;
};

interface SuiteTraces {
  goldens: Traces;
  known: readonly KnownDifference[];
  exclusions: readonly TraceExclusion[];
  regressions?: readonly TraceRegression[];
}

export async function loadSuiteTraces(repoRoot: string, lane: Lane): Promise<SuiteTraces | undefined> {
  const inventory = JSON.parse(await readFile(join(repoRoot, 'rust/parity/suite-trace-regressions.json'), 'utf8')) as {
    lanes: Readonly<Record<string, readonly TraceRegression[]>>;
  };
  const entries = inventory.lanes[lane] ?? [];
  const goldens = await readTraces(join(repoRoot, 'rust/parity/suite-traces', lane), 'json');
  const keys = new Set<string>();
  for (const entry of entries) {
    const key = JSON.stringify([entry.suite, entry.test]);
    if (keys.has(key) || !Object.hasOwn(goldens.get(entry.suite) ?? {}, entry.test)) {
      throw new Error(`Duplicate or missing golden for trace regression: ${entry.suite} > ${entry.test}`);
    }
    keys.add(key);
  }
  const exclusions = broadcastExclusions(await readTraceExclusions(repoRoot, lane));
  assertNoUnstableOriginalGoldens(goldens, exclusions);
  if (!goldens.size && !exclusions.some(isUnstableOriginal)) return;
  const known = await readKnownDifferences(repoRoot);
  return { goldens, known: known.filter(entry => entry.path.startsWith('$.broadcast')), exclusions,
    regressions: entries };
}

export function hasSuiteTrace(fixtures: SuiteTraces | undefined, suite: string): fixtures is SuiteTraces {
  return fixtures !== undefined && (fixtures.goldens.has(suite)
    || fixtures.exclusions.some(entry => entry.suite === suite && isUnstableOriginal(entry)));
}

export function compareSuiteTrace(
  suite: string, goldens: SuiteTraces, actual: Traces, controller: 'original' | 'rust',
) {
  if (!hasSuiteTrace(goldens, suite)) throw new Error(`No golden trace for ${suite}.`);
  const expected = goldens.goldens.get(suite) ?? {};
  return compareTraces(new Map([[suite, expected]]), actual,
    controller === 'rust' ? goldens.known : [], goldens.exclusions);
}

// A named replay compares its one test as the suite run would, so the same known differences
// and exclusions apply to it. Known differences of the suite's other titles are left out: a
// comparison reports each known difference without a recorded case, and a named replay records
// only its own title.
export function compareNamedTrace(
  fixtures: SuiteTraces, suite: string, name: string, expected: Json, actual: Json, controller: 'original' | 'rust' = 'rust',
): TraceDifference | undefined {
  const known = fixtures.known.filter(entry => entry.case === name);
  return compareSuiteTrace(suite, { ...fixtures, known, goldens: new Map([[suite, { [name]: expected }]]) },
    new Map([[suite, { [name]: actual }]]), controller).problems[0];
}

export function trackTraceRegressions(comparison: ReturnType<typeof compareSuiteTrace>, suite: string,
  fixtures: SuiteTraces, controller: 'original' | 'rust') {
  const listed = new Map((controller === 'rust' ? fixtures.regressions ?? [] : [])
    .filter(entry => entry.suite === suite).map(entry => [entry.test, entry]));
  const open: TraceDifference[] = [];
  const moved: TraceDifference[] = [];
  const unexpected: TraceDifference[] = [];
  for (const problem of comparison.problems) {
    const { test, difference } = problem;
    const entry = problem.suite === suite ? listed.get(test) : undefined;
    if (entry) {
      open.push(problem);
      if (entry.path !== difference.path || entry.expected !== difference.expected || entry.actual !== difference.actual) moved.push(problem);
    } else {
      unexpected.push(problem);
    }
    if (entry) listed.delete(test);
  }
  const remaining = [...listed.values()];
  return { open, moved, unexpected, stale: remaining.filter(entry => !entry.intermittent),
    intermittentMatches: remaining.filter(entry => entry.intermittent) };
}

export function traceContext(value: Json | undefined, path: string): string {
  const parts = parseJsonPath(path);
  let context: Json[] | undefined;
  let offset = 0;
  let cursor = 0;
  for (const part of parts) {
    if (Array.isArray(value) && typeof part === 'number') {
      if (!context) {
        offset = Math.max(0, part - 2);
        cursor = part;
        context = value.slice(offset, part + 3);
      }
      value = value.at(part);
    } else {
      value = typeof part === 'string' && isObject(value) ? value[part] : undefined;
    }
  }
  if (!context && Array.isArray(value)) context = value.slice(0, 5);
  if (!context) return value === undefined ? '(absent)' : JSON.stringify(value).slice(0, 300);
  return context.map((event, index) => `${offset + index === cursor ? '*' : ' '} ${offset + index}: ${JSON.stringify(event).slice(0, 300)}`).join('\n');
}
