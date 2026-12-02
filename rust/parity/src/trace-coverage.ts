import { junitTestIdentity, type JunitReport } from '../compare-junit.js';
import type { OriginalOnlyTest } from './suite-outcomes.js';
import { hasSuiteTrace, suiteTraceTitles, type SuiteTraces } from './suite-trace-check.js';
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

// Checks only which titles an original run captured, from the suites runner's own title classification, so
// order and payload variance cannot fail it and no content problem can hide a missing title. The runner
// captures only suites with a golden or declaration on the lane, so a suite it does not trace is skipped too.
// A stale golden still counts as a golden here: its title must be captured.
export function traceCoverageGaps(
  fixtures: SuiteTraces | undefined, captured: Traces, ran: ReadonlySet<string>,
  originalOnly: ReadonlyMap<string, readonly OriginalOnlyTest[]> = new Map(),
): TraceCoverageGap[] {
  const gaps: TraceCoverageGap[] = [];
  for (const suite of [...new Set([...ran, ...captured.keys()])].sort()) {
    if (!hasSuiteTrace(fixtures, suite)) continue;
    const own: Traces = new Map(captured.has(suite) ? [[suite, captured.get(suite)!]] : []);
    const file = suite.slice('integration-tests/'.length);
    for (const { test, declared, recorded, received } of suiteTraceTitles(suite, fixtures, own, 'original', originalOnly.get(file) ?? [])) {
      if (declared) continue;
      if (recorded !== undefined && received === undefined) gaps.push({ suite, test, gap: 'golden not captured' });
      if (recorded === undefined && received !== undefined) gaps.push({ suite, test, gap: 'captured without a golden or declaration' });
    }
  }
  return gaps;
}
