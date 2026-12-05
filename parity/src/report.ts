import { createHash } from 'node:crypto';
import type { Golden } from './golden.js';
import { replayHttpFraming } from './http-framing.js';
import { compareWithKnown, missingKnownCase, type KnownDifference } from './known-differences.js';
import type { CaseRun } from './runner.js';
import { DISK_SNAPSHOT } from './scenario.js';
import type { Difference } from './wildcard.js';

export interface CaseResult {
  scenario: string;
  name: string;
  difference: Difference | null;
}

export interface ScenarioResult {
  scenario: string;
  missingGolden: boolean;
  cases: CaseResult[];
}

export function compareScenario(golden: Golden | null, runs: CaseRun[], scenario: string, known: readonly KnownDifference[] = []): ScenarioResult {
  if (!golden) {
    return { scenario, missingGolden: true, cases: [] };
  }
  const result = (name: string, difference: Difference | null): CaseResult => ({ scenario, name, difference });
  const byName = new Map(runs.map((run) => [run.name, run]));
  const recorded = new Set(golden.cases.map((expected) => expected.name));
  const approvals = known.filter((entry) => entry.scope === 'scenario' && entry.name === scenario);
  const cases = golden.cases.map((expected) => {
    const run = byName.get(expected.name);
    if (!run) return result(expected.name, { path: '$', kind: 'missing', expected: 'a recorded case', actual: '(case no longer generated)' });
    const { unresolvedPlaceholder } = run;
    const caseApprovals = approvals.filter((entry) => entry.case === expected.name);
    const difference: Difference | null = unresolvedPlaceholder !== undefined
      ? { path: '$.request', kind: 'missing', expected: 'all response placeholders resolved', actual: unresolvedPlaceholder }
      : compareWithKnown(...replayHttpFraming(expected.expected, run.capture), caseApprovals);
    return result(expected.name, difference);
  });
  // A step added without recording again would otherwise never be checked.
  const unrecorded = runs.filter((run) => !recorded.has(run.name)).map((run) =>
    result(run.name, { path: '$', kind: 'extra', expected: '(not recorded)', actual: 'a generated case; run bun run parity:record' }));
  const stale = approvals.filter((entry) => !recorded.has(entry.case) && !byName.has(entry.case));
  return { scenario, missingGolden: false, cases: [...cases, ...unrecorded, ...stale.map((entry) => result(entry.case, missingKnownCase(entry)))] };
}

export function replayPassed(results: ScenarioResult[]): boolean {
  return results.every((result) => !result.missingGolden
    && result.cases.every((entry) => entry.difference === null));
}

function snapshotMatched(result: ScenarioResult): boolean {
  const snapshot = result.cases.find((entry) => entry.name === DISK_SNAPSHOT);
  return snapshot !== undefined && snapshot.difference === null;
}

// Failures that differ the same way share one field and kind, so one port bug
// that breaks forty cases is one row in the report.
function differenceGroup(result: CaseResult): { field: string; kind: string } {
  const difference = result.difference!;
  return { field: difference.path.replace(/\[\d+\]/g, '[]'), kind: difference.kind };
}

function shortId(text: string): string {
  return createHash('sha256').update(text).digest('hex').slice(0, 6);
}

function cell(text: string): string {
  return text.replaceAll('|', '\\|').replaceAll('\n', ' ');
}

// What a replay prints: the head of a report, with the scenarios that were
// never recorded, and the first difference of each of the first failing cases.
export function replaySummary(results: ScenarioResult[], report: string): string {
  const failing = results.flatMap((result) => result.cases).filter((result) => result.difference);
  const shown = [report.split('\n\n## ', 1)[0]!];
  for (const result of failing.slice(0, 20)) {
    shown.push(`FAIL ${result.scenario}/${result.name} at ${result.difference!.path}: expected ${result.difference!.expected}, got ${result.difference!.actual}`);
  }
  return shown.join('\n');
}

// Renders a report with no timings or temporary paths, so two replays of the
// same build write the same file and it can be diffed in CI.
export function renderReport(label: string, results: ScenarioResult[], failure?: string): string {
  const cases = results.flatMap((result) => result.cases);
  const failing = cases.filter((result) => result.difference);
  const lines: string[] = [];
  lines.push('# Parity replay report', '');
  lines.push(`Build: \`${label}\``, '');
  if (failure !== undefined) {
    lines.push('**Incomplete replay.** Counts cover completed scenarios only.', '',
      ...failure.trimEnd().split('\n').map((line) => `    ${line}`), '');
  }
  lines.push(`Passed: ${cases.length - failing.length}/${cases.length} cases`);
  lines.push(`Mismatching: ${failing.length}/${cases.length} cases`);
  lines.push(`Disk snapshots matched: ${results.filter(snapshotMatched).length}/${results.length} scenarios`);
  const missing = results.filter((result) => result.missingGolden).map((result) => result.scenario);
  if (missing.length > 0) lines.push('', `Never recorded: ${missing.join(', ')}`);

  if (failing.length > 0) {
    const groups = new Map<string, { field: string; kind: string; cases: CaseResult[] }>();
    for (const result of failing) {
      const { field, kind } = differenceGroup(result);
      const key = `${field}|${kind}`;
      const group = groups.get(key) ?? { field, kind, cases: [] };
      group.cases.push(result);
      groups.set(key, group);
    }
    lines.push('', '## Distinct differences', '', '| id | count | field | kind | first case |', '| --- | ---: | --- | --- | --- |');
    const ordered = [...groups.entries()].sort((left, right) =>
      right[1].cases.length - left[1].cases.length || left[0].localeCompare(right[0]));
    for (const [key, { field, kind, cases: group }] of ordered) {
      lines.push(`| ${shortId(key)} | ${group.length} | \`${cell(field)}\` | ${kind} | ${cell(`${group[0].scenario}/${group[0].name}`)} |`);
    }
  }

  lines.push('', '## Scenarios', '');
  lines.push('| scenario | passed | mismatching |', '| --- | ---: | ---: |');
  for (const result of results) {
    const runCount = result.cases.length;
    const mismatching = result.cases.filter((entry) => entry.difference !== null).length;
    lines.push(`| ${result.scenario} | ${runCount - mismatching}/${runCount} | ${mismatching} |`);
  }

  if (failing.length > 0) {
    lines.push('', '## Failing cases');
    for (const result of failing) {
      const difference = result.difference!;
      lines.push('', `### ${result.scenario}/${result.name}`, '');
      lines.push(`- at \`${difference.path}\` (${difference.kind})`);
      lines.push(`- expected: \`${cell(difference.expected)}\``);
      lines.push(`- actual: \`${cell(difference.actual)}\``);
    }
  }
  return `${lines.join('\n')}\n`;
}
