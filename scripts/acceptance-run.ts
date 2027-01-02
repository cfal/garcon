import { mkdir, rm } from 'node:fs/promises';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { scenarios } from '../integration-tests/acceptance/catalog.js';

const { values } = parseArgs({
  options: {
    scenario: { type: 'string', multiple: true, default: [] },
    all: { type: 'boolean' },
    record: { type: 'boolean' },
  },
});
const ids = scenarios.map(({ id }) => id);
const selected = values.all ? ids : values.scenario;
const unknown = selected.filter(id => !ids.includes(id));
if (!selected.length || unknown.length) {
  throw new Error(`Choose --all or --scenario ID.\n${scenarios.map(({ id, title }) => `${id}: ${title}`).join('\n')}`);
}
await import('./prepare-integration-binaries.js');

const cwd = join(import.meta.dir, '../integration-tests');
const artifacts = join(cwd, 'artifacts/acceptance');
const results: Record<string, 'passed' | 'failed'> = {};
if (values.record) {
  await rm(artifacts, { recursive: true, force: true });
  await mkdir(artifacts, { recursive: true });
}
for (const id of selected) {
  const child = Bun.spawn(['bun', 'test', '--max-concurrency=1', '--timeout=270000', `tests/acceptance/${id}.test.ts`], {
    cwd, stdout: 'inherit', stderr: 'inherit', timeout: 285_000,
    env: { ...process.env, GARCON_ACCEPTANCE_DIRECTORY: values.record ? artifacts : '' },
  });
  const passed = await child.exited === 0 && (!values.record || await Bun.file(join(artifacts, id + '.webm')).exists());
  results[id] = passed ? 'passed' : 'failed';
  if (!passed) process.exitCode = 1;
  if (values.record) await Bun.write(join(artifacts, 'results.json'), JSON.stringify(results));
}
console.table(results);
