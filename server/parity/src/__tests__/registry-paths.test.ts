import { expect, test } from 'bun:test';
import { stat } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import legacyLaunchCohorts from '../../legacy-launch-cohorts.json';
import nativeCounterparts from '../../suite-native-counterparts.json';
import originalOnly from '../../suite-original-only.json';
import searchRebuildProgress from '../../search-rebuild-progress.json';
import regressions from '../../suite-trace-regressions.json';
import traceExclusions from '../../trace-unstable.json';
import { readKnownDifferences } from '../known-differences.js';

test('parity registries reference existing repository files', async () => {
  const repoRoot = resolve(import.meta.dir, '../../../..');
  const suitePath = (suite: string) => join('integration-tests', suite);
  const known = await readKnownDifferences(repoRoot);
  // Scenario names are logical IDs, and the entries' path fields are JSONPaths.
  const registries = {
    'suite-native-counterparts.json': Object.entries(nativeCounterparts).flatMap(([suite, native]) => [suitePath(suite), native]),
    'suite-original-only.json': originalOnly.flatMap(({ file, nativeCounterpart }) => [suitePath(file), nativeCounterpart]),
    'trace-unstable.json': traceExclusions.map(({ suite }) => suite),
    'search-rebuild-progress.json': searchRebuildProgress.map(({ suite }) => suite),
    'suite-trace-regressions.json': Object.values(regressions.lanes).flatMap(entries => entries.map(({ suite }) => suite)),
    'known-differences.json': known.filter(({ scope }) => scope === 'suite').map(({ name }) => name),
    'legacy-launch-cohorts.json': legacyLaunchCohorts.map(({ suite }) => suite),
  };
  const missing: string[] = [];
  for (const [registry, files] of Object.entries(registries)) {
    for (const file of new Set(files)) {
      const info = await stat(join(repoRoot, file)).catch((error: NodeJS.ErrnoException) => {
        if (error.code !== 'ENOENT' && error.code !== 'ENOTDIR') throw error;
      });
      if (!info?.isFile()) missing.push(`${registry}: ${file}`);
    }
  }
  expect(missing).toEqual([]);
});
