import { resolve } from 'node:path';
import { renderReport, type ScenarioResult } from '../report.js';
import type { Json } from '../wildcard.js';
import { readCases, type RecordedCase } from './cases.js';
import { compareResult } from './comparison.js';
import { EVALUATE_STALL_MS, evaluateInputs, type Evaluation } from './record.js';

// An outcome that is not an encoded result, as the value the comparison sees.
function captureOf(evaluation: Evaluation): Json {
  if ('result' in evaluation) return evaluation.result;
  if ('timedOut' in evaluation) return { 'no outcome within': `${EVALUATE_STALL_MS} ms` };
  if ('missing' in evaluation) return { 'no longer exported': true };
  return { 'not encodable': `${evaluation.notCaptured.type} at ${evaluation.notCaptured.path}` };
}

// Calls the original with every case in a fresh process and compares each
// outcome with the recorded result.
export async function replayCases(modulePath: string, cases: RecordedCase[], label: string, instances = false): Promise<ScenarioResult> {
  const evaluations = await evaluateInputs(modulePath, cases, EVALUATE_STALL_MS, instances);
  return {
    scenario: label,
    missingGolden: false,
    cases: cases.map((entry, index) => ({
      scenario: label, name: entry.id, difference: compareResult(entry.result, captureOf(evaluations[index]!)),
    })),
  };
}

// Replays a recording on disk against the original. Fails before any call
// when the case file was edited.
export async function replayUnit(repoRoot: string, outDirectory: string): Promise<ScenarioResult> {
  const { manifest, cases } = await readCases(outDirectory);
  return replayCases(resolve(repoRoot, manifest.module), cases, manifest.module, manifest.instances === true);
}

export function renderUnitReport(result: ScenarioResult): string {
  return renderReport('original', [result]);
}
