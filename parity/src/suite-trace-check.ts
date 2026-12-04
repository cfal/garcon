import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { readKnownDifferences, suiteKnownDifferencesForLane, type KnownDifference } from './known-differences.js';
import type { Lane } from './suite-lanes.js';
import { readSearchRebuildProgress, type SearchRebuildProgress } from './search-rebuild-progress.js';
import { originalOnlyTitle, type OriginalOnlyTest } from './suite-outcomes.js';
import { broadcastExclusions, isReceiveOrderPath, isSuiteTracePath, isUnstableOriginal, readTraceExclusions, type TraceExclusion } from './trace-unstable.js';
import { compareTraces, isStrictGolden, readTraces, traceTitles, type TraceDifference, type TraceTitle, type Traces } from './traces.js';
import { isObject, parseJsonPath, type Json } from './wildcard.js';

type TraceRegression = Pick<TraceDifference, 'suite' | 'test'> & Pick<TraceDifference['difference'], 'path' | 'expected' | 'actual'> & {
  intermittent?: boolean;
};

export interface SuiteTraces {
  goldens: Traces;
  known: readonly KnownDifference[];
  exclusions: readonly TraceExclusion[];
  regressions?: readonly TraceRegression[];
  rebuildProgress?: readonly SearchRebuildProgress[];
}

export async function loadSuiteTraces(repoRoot: string, lane: Lane): Promise<SuiteTraces | undefined> {
  const inventory = JSON.parse(await readFile(join(repoRoot, 'parity/suite-trace-regressions.json'), 'utf8')) as {
    lanes: Readonly<Record<string, readonly TraceRegression[]>>;
  };
  const entries = inventory.lanes[lane] ?? [];
  const exclusions = broadcastExclusions(await readTraceExclusions(repoRoot, lane));
  const goldens = await readTraces(join(repoRoot, 'parity/suite-traces', lane), 'json', exclusions);
  const keys = new Set<string>();
  for (const entry of entries) {
    const key = JSON.stringify([entry.suite, entry.test]);
    if (keys.has(key) || !Object.hasOwn(goldens.get(entry.suite) ?? {}, entry.test)) {
      throw new Error(`Duplicate or missing golden for trace regression: ${entry.suite} > ${entry.test}`);
    }
    keys.add(key);
  }
  // A declaration identifies a particular span in a strict golden.
  const rebuildProgress = await readSearchRebuildProgress(repoRoot, lane);
  for (const entry of rebuildProgress) {
    if (!isStrictGolden(goldens.get(entry.suite)?.[entry.test])) {
      throw new Error(`Search rebuild progress declaration without a strict golden: ${entry.suite} > ${entry.test}`);
    }
  }
  if (!goldens.size && !exclusions.some(isUnstableOriginal)) return;
  const known = suiteKnownDifferencesForLane(await readKnownDifferences(repoRoot), lane);
  return { goldens, known: known.filter(entry => isSuiteTracePath(entry.path)), exclusions,
    regressions: entries, rebuildProgress };
}

export function hasSuiteTrace(fixtures: SuiteTraces | undefined, suite: string): fixtures is SuiteTraces {
  return fixtures !== undefined && (fixtures.goldens.has(suite)
    || fixtures.exclusions.some(entry => entry.suite === suite && isUnstableOriginal(entry)));
}

export function originalOnlyTraceTitles(titles: Iterable<string>, declarations: readonly OriginalOnlyTest[]): Map<string, string> {
  const available = new Set(titles);
  const skipped = new Map<string, string>();
  for (const entry of declarations) {
    const title = originalOnlyTitle(entry);
    const count = entry.occurrences ?? 1;
    let matches = available.has(title) ? [title] : [];
    // JUnit keeps the format of repeated titles; trace keys hold the expanded names.
    if (count > 1 && /%[sidfjop#]/.test(title)) {
      const parts = title.split(/(%[sidfjop#%])/).map((text, index) =>
        index % 2 === 0 ? text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') : text === '%%' ? '%' : '.*');
      const pattern = new RegExp(`^${parts.join('')}$`);
      matches = [...available].filter(name => pattern.test(name));
    }
    if (matches.length > count) throw new Error(`Ambiguous original-only trace titles for ${entry.file}: ${title}`);
    for (const name of matches) {
      if (skipped.has(name)) throw new Error(`Duplicate original-only trace title for ${entry.file}: ${name}`);
      skipped.set(name, entry.nativeCounterpart);
    }
  }
  return skipped;
}

export function originalOnlyTraceStatus(counterpart: string): string {
  return `not compared (original-only, counterpart: ${counterpart})`;
}

export function scopedOriginalOnlyTraceTitles(expected: Record<string, Json>, titles: Iterable<string>, controller: 'original' | 'rust',
  declarations: readonly OriginalOnlyTest[]): Map<string, string> {
  const skipped = originalOnlyTraceTitles(titles, declarations);
  if (controller === 'original') {
    for (const test of skipped.keys()) if (isStrictGolden(expected[test])) skipped.delete(test);
  }
  return skipped;
}

// Prepares one suite as a suites run compares it: original-only titles leave both sides, and only the
// controller's known differences apply.
function suiteComparison(
  suite: string, goldens: SuiteTraces, actual: Traces, controller: 'original' | 'rust',
  originalOnly: readonly OriginalOnlyTest[],
) {
  if (!hasSuiteTrace(goldens, suite)) throw new Error(`No golden trace for ${suite}.`);
  const expected = goldens.goldens.get(suite) ?? {};
  const known = controller === 'rust' ? goldens.known : [];
  const received = actual.get(suite) ?? {};
  const skipped = originalOnly.length ? scopedOriginalOnlyTraceTitles(expected, [
    ...Object.keys(expected), ...Object.keys(received),
    ...known.flatMap(entry => entry.scope === 'suite' && entry.name === suite ? [entry.case] : []),
    ...(goldens.regressions ?? []).flatMap(entry => entry.suite === suite ? [entry.test] : []),
  ], controller, originalOnly) : new Map<string, string>();
  const retain = (titles: Record<string, Json>) => skipped.size
    ? Object.fromEntries(Object.entries(titles).filter(([test]) => !skipped.has(test))) : titles;
  return {
    expected, skipped,
    retainedGoldens: new Map([[suite, retain(expected)]]) as Traces,
    retainedActual: skipped.size && actual.has(suite) ? new Map(actual).set(suite, retain(received)) : actual,
    known: known.filter(entry => entry.name !== suite || !skipped.has(entry.case)),
  };
}

export function compareSuiteTrace(
  suite: string, goldens: SuiteTraces, actual: Traces, controller: 'original' | 'rust',
  originalOnly: readonly OriginalOnlyTest[] = [],
) {
  const { expected, skipped, retainedGoldens, retainedActual, known } = suiteComparison(suite, goldens, actual, controller, originalOnly);
  return {
    ...compareTraces(retainedGoldens, retainedActual, known, goldens.exclusions, goldens.rebuildProgress),
    notCompared: [...skipped].map(([test, nativeCounterpart]) => ({ test, nativeCounterpart, bothSides: !isStrictGolden(expected[test]) })),
  };
}

/** Lists one suite's titles as compareSuiteTrace classifies them, before any content is compared. */
export function suiteTraceTitles(
  suite: string, goldens: SuiteTraces, actual: Traces, controller: 'original' | 'rust',
  originalOnly: readonly OriginalOnlyTest[] = [],
): TraceTitle[] {
  const { retainedGoldens, retainedActual } = suiteComparison(suite, goldens, actual, controller, originalOnly);
  return traceTitles(retainedGoldens, retainedActual, goldens.exclusions).filter(title => title.suite === suite);
}

// A named replay compares its one test as the suite run would, so the same known differences
// and exclusions apply to it. Known differences of the suite's other titles are left out: a
// comparison reports each known difference without a recorded case, and a named replay records
// only its own title.
export function compareNamedTrace(
  fixtures: SuiteTraces, suite: string, name: string, expected: Json, actual: Json, controller: 'original' | 'rust' = 'rust',
) {
  const known = fixtures.known.filter(entry => entry.case === name);
  return compareSuiteTrace(suite, { ...fixtures, known, goldens: new Map([[suite, { [name]: expected }]]) },
    new Map([[suite, { [name]: actual }]]), controller);
}

export function trackTraceRegressions(comparison: ReturnType<typeof compareSuiteTrace>, suite: string,
  fixtures: SuiteTraces, controller: 'original' | 'rust') {
  // A stale golden is re-recorded before its listed divergences can be judged.
  const skipped = new Set([...comparison.notCompared.map(entry => entry.test), ...comparison.stale.map(entry => entry.test)]);
  const listed = new Map((controller === 'rust' ? fixtures.regressions ?? [] : [])
    .filter(entry => entry.suite === suite && !skipped.has(entry.test)).map(entry => [entry.test, entry]));
  const open: TraceDifference[] = [];
  const moved: TraceDifference[] = [];
  const unexpected: TraceDifference[] = [];
  const accepted: TraceRegression[] = [];
  const unclassified: TraceRegression[] = [];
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
  for (const observation of comparison.receiveOrder) {
    if (observation.suite !== suite || observation.kind === 'contract also differs') continue;
    const entry = listed.get(observation.test);
    if (!entry || !isReceiveOrderPath(entry.path)) continue;
    (observation.kind === 'accepted interleaving' ? accepted : unclassified).push(entry);
    listed.delete(observation.test);
  }
  const remaining = [...listed.values()];
  return { open, moved, unexpected, accepted, unclassified, stale: remaining.filter(entry => !entry.intermittent),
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
