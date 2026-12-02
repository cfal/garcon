import { readFileSync } from 'node:fs';
import { junitTestIdentity, parseJunit } from '../../../../parity/compare-junit.ts';
import type { EventStep } from './event-converter.ts';

interface RecordedCase {
  id: string;
  fn: string;
  args: unknown[];
}

function readLines<T>(path: string): T[] {
  return readFileSync(path, 'utf8').trimEnd().split('\n').map(text => JSON.parse(text) as T);
}

const [junitPath, groupsPath] = process.argv.slice(2);
if (!junitPath || !groupsPath) throw new Error('Pass a Bun JUnit report and an event group file.');
const groups = readLines<EventStep[][]>(groupsPath);
const tests = [...parseJunit(readFileSync(junitPath, 'utf8'))].flatMap(([key, outcomes]) => {
  const [, , title] = junitTestIdentity(key);
  return outcomes.map((outcome, index) => ({
    title: outcomes.length === 1 ? title : `${title} (case ${index + 1})`,
    outcome,
  }));
});
if (groups.length !== tests.length || tests.some(({ outcome }) => outcome !== 'pass')) {
  throw new Error(`Expected ${groups.length} passing test results; got ${tests.length}`);
}
const casesPath = new URL('../cases/event-converter/cases.jsonl', import.meta.url).pathname;
const byInput = new Map<string, string>();
for (const { id, fn, args } of readLines<RecordedCase>(casesPath)) {
  if (fn === 'scriptedAntigravityEvents') byInput.set(JSON.stringify(args[0]), id);
}
let traced = 0;
for (const [index, { title }] of tests.entries()) {
  const group = groups[index]!;
  const ids = group.map(steps => byInput.get(JSON.stringify(steps)));
  const complete = ids.length > 0 && ids.every(id => id !== undefined);
  if (complete) traced++;
  console.log(`${complete ? 'traced' : 'missing'}\t${title}\t${ids.map(id => id ?? 'unrecorded').join(', ')}`);
}
console.log(`Recorded converter calls: ${traced}/${tests.length} original tests`);
