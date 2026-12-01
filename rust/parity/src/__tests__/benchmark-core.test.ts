import { expect, test } from 'bun:test';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { readPreviousBenchmark, type CoreFallback } from '../benchmark-core.js';

const native = 'Rust native';
const metadata = { commit: 'benchmark-fixture', repetitions: 2 };
const scenario = { name: 'transcript page, newest', clients: 1, profile: 'small' } as const;
const { name, clients } = scenario;
const fixture = { configuration: native, round: 1 };
const empty: CoreFallback = { ...fixture, profile: 'empty', requests: 0 };
const small: CoreFallback = { ...fixture, profile: 'small', requests: 0 };

async function importRaw(fallback: CoreFallback[]) {
  const root = await mkdtemp(join(tmpdir(), 'garcon-benchmark-core-'));
  const path = join(root, 'previous.json');
  const raw = { metadata, processes: [fixture], load: [{ ...fixture, name, clients }], omissions: [], fallback };
  try {
    await writeFile(path, JSON.stringify(raw));
    return await readPreviousBenchmark<typeof raw>(path, metadata, [scenario], native);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

test('refuses an aborted native core run with timings saved before the fallback check', async () => {
  const otherFixtures = [empty, { ...small, round: 2 }, { ...small, configuration: 'Bun original' }];
  await expect(importRaw(otherFixtures)).rejects.toThrow('lacks a zero-fallback record (round 1, small)');
});

test('refuses native process timings without an empty-profile record', async () => {
  await expect(importRaw([small])).rejects.toThrow('lacks a zero-fallback record (round 1, empty)');
});

test('refuses an explicit native fallback even if a zero record also exists', async () => {
  await expect(importRaw([empty, small, { ...small, requests: 1 }])).rejects.toThrow('used fallback (round 1, small)');
});

test('imports timings with matching zero-fallback records', async () => {
  const raw = await importRaw([empty, small]);
  expect(raw.processes).toEqual([fixture]);
  expect(raw.load).toEqual([{ ...fixture, name, clients }]);
});
