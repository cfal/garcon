import { expect, test } from 'bun:test';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { BENCHMARK_RAW_VERSION, readPreviousBenchmark } from '../benchmark-core.js';
import { renderWorkloads, type WorkloadData } from '../benchmark-workloads.js';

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

test('refuses the previous differential benchmark format', async () => {
  const differential = { ...raw, version: 2, load: [...raw.load, { configuration: 'Bun original' }] };
  await expect(importRaw(differential)).rejects.toThrow('incompatible benchmark format');
});

test('refuses current-format samples from a different build or method', async () => {
  await expect(importRaw({ ...raw, metadata: { ...metadata, repetitions: 1 } })).rejects.toThrow('different method or build');
});

test('imports current-format samples from the same build and method', async () => {
  expect(await importRaw(raw)).toEqual(raw);
});

test('renders complete native workloads without a second stack', () => {
  const native = {
    section: 'G', name: 'Bulk lane file read', configuration: 'Rust native + Rust worker', clients: 1, round: 1,
    operationMs: [25], elapsedMs: 25, bytes: 10, cpuMicros: 150, rssMiB: 12, peakRssMiB: null,
    rssProbeCount: 0, providerChunks: 0, providerRows: 0, broadcastRows: 0, probeMs: [], stalls: [],
  } satisfies WorkloadData['samples'][number];
  const samples = [native, { ...native, round: 2 }, { ...native, name: 'Incomplete sample' }];
  const report = renderWorkloads({ samples, omissions: [] }, 2).join('\n');
  expect(report).toContain('| Bulk lane file read | 1 | Rust native + Rust worker |');
  expect(report).not.toContain('Incomplete sample');
});
