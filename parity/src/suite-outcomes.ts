import { compareOutcomes, junitTestIdentity, junitTestKey, occurrenceLabel, type JunitFailure, type JunitReport, type Outcome } from '../compare-junit.js';
import type { Lane } from './suite-lanes.js';

export interface OriginalOnlyTest {
  file: string;
  classname?: string;
  name: string;
  occurrences?: number;
  reason: string;
  nativeCounterpart: string;
}

export interface SuiteRun {
  outcomes: JunitReport;
  launches?: ReadonlySet<string>;
  error?: string;
  failures?: readonly JunitFailure[];
  stderr?: string;
  /** Processes the suite's fixtures reaped after a stop, one line each. */
  strays?: readonly string[];
}

export function originalLaunchRejection(launches: ReadonlySet<string>, lane: Lane, context: string): string | undefined {
  for (const launch of launches) {
    if (!launch.endsWith(':original')) return `Non-original launch ${JSON.stringify(launch)} in ${context}`;
  }
  if (!launches.has('controller:original')) return `No original controller launch in ${context}`;
  if (lane !== 'local' && !launches.has('worker:original')) return `No original worker launch in ${context}`;
}

export function capturedOriginalController(launches: ReadonlySet<string> | undefined): boolean {
  return !!launches?.has('controller:original') && !launches.has('controller:rust');
}

const roles = ['controller', 'worker', 'cli'] as const;
type StackCoverage = 'complete' | 'partial' | 'none';

export function stackEvidence(left: SuiteRun, right: SuiteRun, leftStack: readonly string[], rightStack: readonly string[]) {
  const changed = roles.filter((_, index) => leftStack[index] !== rightStack[index]);
  const exercised = { left: [...(left.launches ?? [])].sort(), right: [...(right.launches ?? [])].sort() };
  const required = changed.filter(role => exercised.left.some(launch => launch.startsWith(`${role}:`)));
  const paired = roles.filter((role, index) => {
    return left.launches?.has(`${role}:${leftStack[index]}`) && right.launches?.has(`${role}:${rightStack[index]}`);
  });
  const missing = required.filter(role => !paired.includes(role));
  const coverage: StackCoverage = changed.length === 0 ? (paired.length > 0 ? 'complete' : 'none')
    : missing.length > 0 ? 'partial'
    : required.length > 0 ? 'complete'
    : 'none';
  return { exercised, required, paired, missing, coverage };
}

export function originalOnlyKey(test: OriginalOnlyTest): string {
  return junitTestKey(test.file, test.classname ?? '', test.name);
}

// Declared original-only outcomes do not invalidate raw evidence from the native-active titles.
export function traceCaptureOutcomes(run: SuiteRun, originalOnly: readonly OriginalOnlyTest[] = []) {
  const counts = new Map(originalOnly.map(entry => [originalOnlyKey(entry), entry.occurrences ?? 1]));
  const originalOnlyOutcomes = [...run.outcomes].filter(([key, outcomes]) => outcomes.length <= (counts.get(key) ?? 0));
  const nativeKeys = new Set(originalOnlyOutcomes.map(([key]) => key));
  const rejection = run.error ?? (run.failures?.some(failure => !nativeKeys.has(failure.key)) ? 'Suite assertions failed' : undefined);
  return { rejection, allOriginalOnly: nativeKeys.size > 0 && nativeKeys.size === run.outcomes.size, hasOriginalOnly: nativeKeys.size > 0 };
}

function nameOf(key: string): string {
  const [, classname, name] = junitTestIdentity(key);
  return classname ? `${classname} > ${name}` : name;
}

export function originalOnlyTitle(test: OriginalOnlyTest): string {
  return nameOf(originalOnlyKey(test));
}

export function suiteFailures(run: SuiteRun, other: SuiteRun) {
  return (run.failures ?? []).map(({ key, index, text }) => ({
    test: occurrenceLabel(nameOf(key), index, Math.max(run.outcomes.get(key)?.length ?? 0, other.outcomes.get(key)?.length ?? 0)),
    text,
  }));
}

export function compareSuite(
  left: SuiteRun,
  right: SuiteRun,
  originalController?: { side: 'left' | 'right'; tests: readonly OriginalOnlyTest[] },
  coverage: StackCoverage = 'complete',
) {
  const leftOutcomes = new Map(left.outcomes);
  const rightOutcomes = new Map(right.outcomes);
  const errors: string[] = [];
  if (left.error) errors.push(`left: ${left.error}`);
  if (right.error) errors.push(`right: ${right.error}`);
  const originalOnly = [];
  if (originalController && errors.length === 0) {
    const original = originalController.side === 'left' ? leftOutcomes : rightOutcomes;
    const native = originalController.side === 'left' ? rightOutcomes : leftOutcomes;
    for (const entry of originalController.tests) {
      const key = originalOnlyKey(entry);
      const count = entry.occurrences ?? 1;
      const baseline = original.get(key) ?? [];
      const candidate = native.get(key) ?? [];
      if (baseline.length !== count || baseline.some((outcome) => outcome !== 'pass') || candidate.length > count) {
        errors.push(`Original-only entry ${nameOf(key)} needs ${count} passing original occurrence(s) and no extra native occurrences.`);
        continue;
      }
      for (let index = 0; index < count; index++) {
        const name = occurrenceLabel(nameOf(key), index, count);
        const outcome: Outcome | 'absent' = candidate.at(index) ?? 'absent';
        originalOnly.push({ name, outcome, reason: entry.reason, nativeCounterpart: entry.nativeCounterpart });
      }
      leftOutcomes.delete(key);
      rightOutcomes.delete(key);
    }
  }
  const compared = compareOutcomes(leftOutcomes, rightOutcomes, nameOf);
  if (compared.passedBoth === 0 && !compared.failedBoth.length && !compared.skippedBoth.length
    && !compared.differences.length && !originalOnly.length && !errors.length) {
    errors.push('Neither run reported any tests.');
  }
  const inProcess = coverage === 'none' && (compared.passedBoth > 0 || compared.failedBoth.length > 0 || compared.differences.length > 0);
  const status = errors.length || compared.differences.length ? 'differing' as const
    : compared.failedBoth.length ? 'failed-in-both' as const
    : inProcess ? 'in-process' as const
    : coverage === 'partial' && compared.passedBoth > 0 ? 'partial-stack' as const
    : compared.skippedBoth.length ? 'skipped-in-both' as const
    : compared.passedBoth > 0 ? 'equal' as const
    : 'original-only' as const;
  return { status, errors, originalOnly, inProcess, ...compared };
}
