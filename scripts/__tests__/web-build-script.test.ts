import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';

test('restores locale message modules after the production web build', () => {
  const packageJson = JSON.parse(readFileSync(new URL('../../web/package.json', import.meta.url), 'utf8')) as {
    scripts: { build: string };
  };
  const steps = packageJson.scripts.build.split('&&').map((step) => step.trim());
  expect(steps).toContain('vite build');
  expect(steps).toContain('bun run i18n:compile');
  expect(steps.indexOf('bun run i18n:compile')).toBeGreaterThan(steps.indexOf('vite build'));
});
