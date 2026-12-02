import { junitTestIdentity, type JunitReport } from '../compare-junit.js';
import type { OriginalOnlyTest } from './suite-outcomes.js';
import { compareSuiteTrace, hasSuiteTrace, type SuiteTraces } from './suite-trace-check.js';
import type { Traces } from './traces.js';

export interface TraceCoverageGap {
  suite: string;
  test: string;
  gap: 'captured without a golden or declaration' | 'golden not captured';
}

/** Lists the suites in a JUnit report that ran at least one test. */
export function suitesThatRan(report: JunitReport): Set<string> {
  const ran = new Set<string>();
  for (const [key, outcomes] of report) {
    if (outcomes.some(outcome => outcome !== 'skip')) ran.add(`integration-tests/${junitTestIdentity(key)[0]}`);
  }
  return ran;
}

// Compares only which titles an original run captured, so order and payload variance cannot fail it.
// The suites runner decides what is declared and captures only suites with a golden or declaration on
// the lane, so a suite it does not trace is skipped here too.
export function traceCoverageGaps(
  fixtures: SuiteTraces | undefined, captured: Traces, ran: ReadonlySet<string>,
  originalOnly: ReadonlyMap<string, readonly OriginalOnlyTest[]> = new Map(),
): TraceCoverageGap[] {
  const gaps: TraceCoverageGap[] = [];
  for (const suite of [...new Set([...ran, ...captured.keys()])].sort()) {
    if (!hasSuiteTrace(fixtures, suite)) continue;
    const file = suite.slice('integration-tests/'.length);
    const own: Traces = new Map(captured.has(suite) ? [[suite, captured.get(suite)!]] : []);
    const { problems } = compareSuiteTrace(suite, fixtures, own, 'original', originalOnly.get(file) ?? []);
    for (const { test, difference } of problems) {
      if (difference.path !== '$') continue;
      if (difference.kind === 'extra') gaps.push({ suite, test, gap: 'captured without a golden or declaration' });
      if (difference.kind === 'missing') gaps.push({ suite, test, gap: 'golden not captured' });
    }
  }
  return gaps;
}
