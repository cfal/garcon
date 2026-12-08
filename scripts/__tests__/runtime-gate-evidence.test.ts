import { createHash } from 'node:crypto';
import assert from 'node:assert/strict';
import { expect, test } from 'bun:test';
import { collect, preserveHistory, verifyStorageReportInventory, type MilestoneIndex } from '../runtime-gate-evidence.js';
import { ledgerLifecycleInventory } from '../storage-serving-inventory.js';

const commitSha = 'a'.repeat(40);
const binarySha256 = 'b'.repeat(64);
const archiveSha256 = 'c'.repeat(64);

function report(kinds = ['cold_open', 'full_checkpoint']) {
  const sample = { scheduledUs: 1, observedLatencyUs: 2, timedOut: false, refused: false };
  return {
    schemaVersion: 1, complete: true, metadata: { commitSha, os: 'linux', binarySha256 },
    held_io: kinds.flatMap(kind => [true, false].flatMap(held => Array.from({ length: held ? 10 : 3 }, (_, i) => ({
      kind, held, trial: i + 1, enteredUs: 1, releasedUs: 2, sqlite: { success: true },
      probes: { auth: Array(24).fill(sample), ping: Array(24).fill(sample), append: Array(24).fill(sample) },
    })))),
    held_io_summary: kinds.map(kind => ({ kind, cells: [{ held: true, trials: 10 }, { held: false, trials: 3 }] })),
    warm_latency: [1, 8, 64].flatMap(sockets => [1, 2, 3].map(round => {
      const rows = sockets === 64 ? 1000 : 2000;
      return { sockets, round, rows, socketDeliveries: sockets * rows, samplesUs: Array(rows).fill([1, 2, 3, 4]) };
    })),
    warm_read: { samplesUs: Array(1000).fill(1) },
    memory: { unit: 'bytes', idleAfterWarmup: { rssBytes: 100 }, loadedPeakRssBytes: 200 },
  };
}

function fixture(value = report()) {
  const bytes = new TextEncoder().encode(JSON.stringify(value));
  const first = { runId: 11, artifactId: 12, archiveSha256, result: 'complete' as const, binarySha256,
    reportSha256: createHash('sha256').update(bytes).digest('hex') };
  const row = { commitSha, hosted: { linux: [first], windows: [] } };
  const index: MilestoneIndex = { schemaVersion: 1, milestones: { 'pre-owner-cutover': row } };
  return { index, row: index.milestones['pre-owner-cutover'], first, read: () => bytes };
}

test('checks pinned measurements without promoting a missing platform', () => {
  const { index, read } = fixture();
  const card = collect(index, read);
  expect(card.complete).toBe(false);
  expect(card.milestones[0].witnesses.map(witness => witness.status)).toEqual(['verified', 'pending']);
});

test('refuses a report with the wrong executable digest even when the report digest matches', () => {
  const value = report();
  value.metadata.binarySha256 = 'd'.repeat(64);
  const { index, read } = fixture(value);
  expect(() => collect(index, read)).toThrow('executable digest mismatch');
});

test('refuses a required checkpoint witness filtered to zero', () => {
  const value = report();
  value.held_io = value.held_io.filter(trial => trial.kind !== 'full_checkpoint');
  const { index, read } = fixture(value);
  expect(() => collect(index, read)).toThrow('required held I/O witness missing, duplicated, or filtered');
});

test('refuses a complete cell whose sample set is missing', () => {
  const value = report();
  Reflect.deleteProperty(value.held_io[0].probes, 'append');
  const { index, read } = fixture(value);
  expect(() => collect(index, read)).toThrow('missing or malformed cold_open/append sample set');
});

test('retains an unsuccessful first result through a linked successful retry', () => {
  const { index, row, first, read } = fixture();
  row.hosted.linux = [{ runId: 11, artifactId: 12, archiveSha256, result: 'failed' }];
  const previous = structuredClone(index);
  const retry = { ...first, artifactId: 13, retryOf: 12 };
  row.hosted.linux.push(retry);
  preserveHistory(previous, index);
  const [linux] = collect(index, read).milestones[0].witnesses;
  expect(linux.status).toBe('failed');
  expect(linux.attempts.map(({ artifactId, result }) => [artifactId, result])).toEqual([[12, 'failed'], [13, 'complete']]);
  row.hosted.linux[1] = { ...retry, retryOf: 99 };
  expect(() => collect(index, read)).toThrow('retry must link to the preceding attempt');
  row.hosted.linux = [retry];
  expect(() => preserveHistory(previous, index)).toThrow('prior attempts rewritten or deleted');
});

test('refuses a lifecycle pin with the samples and summary both missing an integrated cell', () => {
  const integrated = ['open-probe', 'physical-close'];
  const kinds = ledgerLifecycleInventory(integrated).kinds.filter(kind => kind !== 'Idle eviction');
  const value = { ...report(kinds), ledgerLifecycleGate: true };
  const { index, row, read } = fixture(value);
  row.integratedStoragePaths = integrated;
  expect(() => collect(index, read)).toThrow('required held I/O witness missing, duplicated, or filtered');
  const previous = structuredClone(index);
  row.integratedStoragePaths = ['open-probe'];
  expect(() => preserveHistory(previous, index)).toThrow('serving inventory rewritten');
});

test.each([
  ['null report', (): unknown => null, /^storage report: missing object$/],
  ['primitive report', (): unknown => 42, /^storage report: missing object$/],
  ['absent held trials', () => ({ ...report(), held_io: undefined }), /^held_io: missing sample set$/],
  ['null held trial', () => ({ ...report(), held_io: [null] }), /^held_io\[0\]: missing object$/],
  ['absent summary', () => ({ ...report(), held_io_summary: undefined }), /^held_io_summary: missing sample set$/],
  ['absent summary cells', () => ({ ...report(), held_io_summary: [{ kind: 'cold_open' }] }), /^held_io_summary\[0\]\/cells: missing sample set$/],
  ['null summary cell', () => ({ ...report(), held_io_summary: [{ kind: 'cold_open', cells: [null] }] }), /^held_io_summary\[0\]\/cells\[0\]: missing object$/],
  ['string summary flag', () => ({ ...report(), held_io_summary: [{ kind: 'cold_open', cells: [{ held: 'true', trials: 10 }] }] }), /^held_io_summary\[0\]\/cells\[0\]\/held: invalid flag$/],
  ['absent warm rounds', () => ({ ...report(), warm_latency: undefined }), /^warm_latency: missing sample set$/],
  ['null warm round', () => ({ ...report(), warm_latency: [null] }), /^warm_latency\[0\]: missing object$/],
] as const)('rejects %s as a typed report validation error', (_label, shape, message) => {
  assert.throws(() => verifyStorageReportInventory(shape()), { name: 'AssertionError', message });
});
