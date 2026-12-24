import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

test.each(['integration-tests', 'rust-parity'])('%s lets running main jobs finish and cancels superseded PR runs', name => {
  const path = resolve(import.meta.dir, `../../.github/workflows/${name}.yml`);
  const workflow = Bun.YAML.parse(readFileSync(path, 'utf8'));
  expect(workflow.concurrency).toEqual({
    group: '${{ github.workflow }}-${{ github.ref }}',
    'cancel-in-progress': "${{ github.ref != 'refs/heads/main' }}",
  });
});
