import { compareOutcomes, junitTestIdentity, junitTestKey, occurrenceLabel, type JunitFailure, type JunitReport, type Outcome } from '../compare-junit.js';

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
}

const roles = ['controller', 'worker', 'cli'] as const;

export function hasStackEvidence(left: SuiteRun, right: SuiteRun, leftStack: readonly string[], rightStack: readonly string[]): boolean {
  const changed = roles.filter((_, index) => leftStack[index] !== rightStack[index]);
  return (changed.length > 0 ? changed : roles).some((role) => {
    const index = roles.indexOf(role);
    return left.launches?.has(`${role}:${leftStack[index]}`) && right.launches?.has(`${role}:${rightStack[index]}`);
  });
}

export function originalOnlyKey(test: OriginalOnlyTest): string {
  return junitTestKey(test.file, test.classname ?? '', test.name);
}

function nameOf(key: string): string {
  const [, classname, name] = junitTestIdentity(key);
  return classname ? `${classname} > ${name}` : name;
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
  exercised = true,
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
  const inProcess = !exercised && (compared.passedBoth > 0 || compared.failedBoth.length > 0 || compared.differences.length > 0);
  const status = errors.length || compared.differences.length ? 'differing' as const
    : compared.failedBoth.length ? 'failed-in-both' as const
    : inProcess ? 'in-process' as const
    : compared.skippedBoth.length ? 'skipped-in-both' as const
    : compared.passedBoth > 0 ? 'equal' as const
    : 'original-only' as const;
  return { status, errors, originalOnly, inProcess, ...compared };
}
