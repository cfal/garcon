import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { projectHttpFraming, requireStableHttpFraming } from './http-framing.js';
import type { Scenario } from './scenario.js';
import { mergeRecordings, wildcardPaths, type Json } from './wildcard.js';
import type { CaseRun } from './runner.js';

const GOLDEN_DIRECTORY = 'parity/golden';

export interface GoldenCase {
  name: string;
  expected: Json;
  noise: string[];
}

export interface Golden {
  scenario: string;
  cases: GoldenCase[];
}

// Merges two native runs into a golden expectation for review.
export function mergeRuns(scenario: Scenario, first: CaseRun[], second: CaseRun[]): Golden {
  if (first.length !== second.length) throw new Error(`${scenario.name}: the two recording runs produced different case counts`);
  for (const runs of [first, second]) {
    const invalid = runs.find((run) => run.unresolvedPlaceholder !== undefined);
    if (invalid) {
      throw new Error(`${scenario.name}: cannot record ${invalid.name}: ${invalid.unresolvedPlaceholder}`);
    }
  }
  return {
    scenario: scenario.name,
    cases: first.map((run, index) => {
      const next = second[index];
      if (run.name !== next.name) throw new Error(`${scenario.name}: recordings disagree on case ${index + 1}`);
      const left = projectHttpFraming(run.capture);
      const right = projectHttpFraming(next.capture);
      requireStableHttpFraming(left, right, `${scenario.name}/${run.name}`);
      const expected = mergeRecordings(left, right);
      return { name: run.name, expected, noise: wildcardPaths(expected) };
    }),
  };
}

export async function writeGolden(repoRoot: string, golden: Golden): Promise<void> {
  const directory = join(repoRoot, GOLDEN_DIRECTORY);
  await mkdir(directory, { recursive: true });
  await writeFile(join(directory, `${golden.scenario}.json`), `${JSON.stringify(golden, null, 2)}\n`);
}

export async function readGolden(repoRoot: string, scenario: string): Promise<Golden | null> {
  try {
    return JSON.parse(await readFile(join(repoRoot, GOLDEN_DIRECTORY, `${scenario}.json`), 'utf8')) as Golden;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return null;
    throw error;
  }
}
