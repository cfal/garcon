import { resolve } from 'node:path';
import { renderReport, type ScenarioResult } from '../report.js';
import type { Difference } from '../wildcard.js';
import { readCases, type RecordedCase } from './cases.js';
import { compareUnitOutcome, readComparisonPolicy, type ComparisonPolicy } from './comparison.js';
import { EVALUATE_STALL_MS, evaluateInputs, type Evaluation } from './record.js';

// An outcome that is not an encoded result, as the value the comparison sees.
function missingOutcome(evaluation: Exclude<Evaluation, { result: unknown }>): Difference {
  const actual = 'timedOut' in evaluation ? `no outcome within ${EVALUATE_STALL_MS} ms`
    : 'missing' in evaluation ? 'no longer exported'
      : `not encodable: ${evaluation.notCaptured.type} at ${evaluation.notCaptured.path}`;
  return { path: '$', kind: 'type', expected: 'a recorded outcome', actual };
}

// Calls the original with every case in a fresh process and compares each
// outcome with the recorded result.
export async function replayCases(modulePath: string, cases: RecordedCase[], label: string, instances = false, policy: ComparisonPolicy = {}): Promise<ScenarioResult> {
  const evaluations = await evaluateInputs(modulePath, cases, EVALUATE_STALL_MS, instances);
  return {
    scenario: label,
    missingGolden: false,
    cases: cases.map((entry, index) => {
      const evaluation = evaluations[index]!;
      const difference = 'result' in evaluation
        ? compareUnitOutcome(entry, evaluation.result, policy)
        : missingOutcome(evaluation);
      return { scenario: label, name: entry.id, difference };
    }),
  };
}

// Replays a recording on disk against the original. Fails before any call
// when the case file was edited.
export async function replayUnit(repoRoot: string, outDirectory: string): Promise<ScenarioResult> {
  const { manifest, cases } = await readCases(outDirectory);
  const policy = await readComparisonPolicy(outDirectory, cases);
  return replayCases(resolve(repoRoot, manifest.module), cases, manifest.module, manifest.instances === true, policy);
}

export function renderUnitReport(result: ScenarioResult): string {
  return renderReport('original', [result]);
}
