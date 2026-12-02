import { expect, test } from 'bun:test';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { BENCHMARK_RAW_VERSION, readPreviousBenchmark } from '../benchmark-core.js';

const metadata = { commit: 'benchmark-fixture', repetitions: 2 };
const raw = { version: BENCHMARK_RAW_VERSION, metadata, load: [{ configuration: 'Rust native' }] };

async function importRaw(input: object) {
  const root = await mkdtemp(join(tmpdir(), 'garcon-benchmark-core-'));
  const path = join(root, 'previous.json');
  try {
    await writeFile(path, JSON.stringify(input));
    return await readPreviousBenchmark<typeof raw>(path, metadata);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

test('refuses the previous three-stack benchmark format', async () => {
  // Raw samples from before the front door was retired: no version, one of its three configurations.
  const legacy = { metadata, load: [{ configuration: 'Default front door' }], fallback: [] };
  await expect(importRaw(legacy)).rejects.toThrow('incompatible benchmark format');
});

test('refuses current-format samples from a different build or method', async () => {
  await expect(importRaw({ ...raw, metadata: { ...metadata, repetitions: 1 } })).rejects.toThrow('different method or build');
});

test('imports current-format samples from the same build and method', async () => {
  expect(await importRaw(raw)).toEqual(raw);
});
