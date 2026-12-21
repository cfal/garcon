import assert from 'node:assert/strict';
import { parseJson, readBytes, runGateCli } from './storage-gate-validation.js';

const limitUs = 25_000;
const families = ['auth', 'ping', 'append'] as const;
type ObjectValue = Record<string, unknown>;

function object(value: unknown, path: string): ObjectValue {
  assert(value && typeof value === 'object' && !Array.isArray(value), `${path}: missing object`);
  return value as ObjectValue;
}

function number(value: unknown, path: string): number {
  assert(typeof value === 'number' && Number.isSafeInteger(value) && value >= 0, `${path}: invalid timestamp or count`);
  return value;
}

function list(value: unknown, path: string, length?: number): unknown[] {
  assert(Array.isArray(value) && (length === undefined || value.length === length), `${path}: incomplete sample inventory`);
  return value;
}

export function checkpointAttribution(sampleValue: unknown, receiptValue: unknown, requestId: string) {
  const sample = object(sampleValue, requestId);
  const receipt = object(receiptValue, requestId);
  assert.equal(receipt.requestId, requestId, `${requestId}: wrong request identity`);
  if (sample.progressLatencyUs === null) return null;
  const witness = object(sample.appendWitness, `${requestId}/appendWitness`);
  const ordinal = number(witness.ordinal, `${requestId}/ordinal`);
  assert.equal(receipt.ordinal, ordinal, `${requestId}: checkpoint trace belongs to a different row`);
  const raw = object(receipt.trace, `${requestId}/trace`);
  const settings = object(raw.writerSettings, `${requestId}/writerSettings`);
  const auto = number(settings.autoCheckpointPages, `${requestId}/autoCheckpointPages`);
  const before = list(raw.walBefore, `${requestId}/walBefore`, 3);
  const after = list(raw.walAfter, `${requestId}/walAfter`, 3);
  const finishedFrames = number(after[1], `${requestId}/walAfter/frames`);
  const backfill = number(after[2], `${requestId}/walAfter/checkpointed`);
  assert.deepEqual([before[0], after[0]], [0, 0], `${requestId}: WAL readback was busy`);
  const scheduled = number(sample.scheduledUs, `${requestId}/scheduledUs`);
  const sent = number(sample.sentUs, `${requestId}/sentUs`);
  const admitted = number(receipt.admittedUs, `${requestId}/admittedUs`);
  const started = number(raw.appendStartedUs, `${requestId}/appendStartedUs`);
  const commitStart = number(receipt.commitStartedUs, `${requestId}/commitStartedUs`);
  const committed = number(receipt.committedUs, `${requestId}/committedUs`);
  const appendEnd = number(raw.appendCompletedUs, `${requestId}/appendCompletedUs`);
  const registered = number(receipt.registeredUs, `${requestId}/registeredUs`);
  const http = number(witness.httpUs, `${requestId}/httpUs`);
  const socket = number(witness.socketUs, `${requestId}/socketUs`);
  const durable = number(witness.durableUs, `${requestId}/durableUs`);
  const progress = number(sample.progressLatencyUs, `${requestId}/progressLatencyUs`);
  assert(scheduled <= sent && sent <= admitted && admitted <= started && started <= commitStart && commitStart <= committed &&
    committed <= appendEnd && appendEnd <= registered && registered <= http && registered <= socket && socket <= durable &&
    progress === Math.max(http, durable) - scheduled, `${requestId}: append trace disagrees with its delivery receipts`);

  let end = started;
  const checkpointLocks = list(raw.checkpointLocks, `${requestId}/checkpointLocks`).map(value => {
    const span = object(value, requestId);
    const entered = number(span.enteredUs, `${requestId}/checkpoint/enteredUs`);
    const exited = number(span.exitedUs, `${requestId}/checkpoint/exitedUs`);
    assert(entered >= end && exited >= entered && exited <= appendEnd, `${requestId}: invalid checkpoint interval`);
    end = exited;
    return { entered, exited };
  });
  const stock = raw.onLoop === true && settings.journalMode === 'wal' && settings.synchronous === 1 &&
    auto === 1000 && settings.busyTimeoutMs === 5000;
  const autoCheckpointUs = stock && finishedFrames >= auto && backfill > 0
    ? checkpointLocks.filter(span => span.entered >= commitStart && span.exited <= committed)
      .reduce((total, span) => total + span.exited - span.entered, 0)
    : 0;
  const overLimit = progress >= limitUs;
  const matched = overLimit && autoCheckpointUs > 0 && progress - autoCheckpointUs < limitUs;
  return { requestId, ordinal, progressUs: progress, autoCheckpointUs, checkpointLocks, walBefore: before, walAfter: after,
    timings: { scheduled, sent, admitted, started, commitStart, committed, registered, http, socket, durable }, overLimit, matched };
}

export function summarizeCheckpointTrace(input: unknown) {
  const report = object(input, 'diagnostic report');
  assert(report.schemaVersion === 1 && report.appendCheckpointDiagnostic === true && report.complete === true,
    'expected a complete append-checkpoint diagnostic, not a serving verdict');
  const metadata = object(report.metadata, 'metadata');
  const trials = list(report.held_io, 'diagnostic trials', 26).map(raw => object(raw, 'trial'));
  const expected = ['cold_open', 'full_checkpoint'].flatMap(kind => [true, false].flatMap(held =>
    Array.from({ length: held ? 10 : 3 }, (_, index) => `${kind}/${held}/${index + 1}`)));
  assert.deepEqual(trials.map(trial => `${trial.kind}/${trial.held}/${trial.trial}`), expected, 'diagnostic trial inventory changed');
  const controls = trials.map((trial, index) => {
    const group = Math.floor(index / 13);
    const trialIndex = index % 13;
    const probes = object(trial.probes, 'probes');
    const traces = list(trial.appendCheckpointTraces, 'append checkpoint traces', 24);
    const appends = list(probes.append, 'append probes', 24).map((value, i) =>
      checkpointAttribution(value, traces[i], `held-${group}-${trialIndex}-${i}`));
    const overLimit = families.flatMap(family => list(probes[family], `${family} probes`, 24).flatMap((value, sample) => {
      const row = object(value, family);
      const latencyUs = row.progressLatencyUs === null ? null : number(row.progressLatencyUs, 'latency');
      if (latencyUs === null || latencyUs < limitUs) return [];
      return [{ family, sample, latencyUs, sentUs: row.sentUs, completedUs: row.completedUs,
        ownCheckpoint: family === 'append' ? appends[sample] : null }];
    }));
    return { kind: trial.kind, held: trial.held, trial: trial.trial, stockCheckpoints: appends.filter(row => (row?.autoCheckpointUs ?? 0) > 0).length,
      totalOverLimit: overLimit.length, matched: overLimit.filter(sample => sample.ownCheckpoint?.matched).length,
      unmatched: overLimit.filter(sample => !sample.ownCheckpoint?.matched).length, overLimit,
      checkpoints: appends.filter(row => (row?.autoCheckpointUs ?? 0) > 0) };
  });
  return { metadata, controls };
}

if (import.meta.main) await runGateCli('storage checkpoint trace', async () => {
  const files = Bun.argv.slice(2);
  assert(files.length > 0, 'usage: bun scripts/storage-checkpoint-trace.ts REPORT.json [...]');
  const flag = files.find(path => path.startsWith('--'));
  assert(!flag, `unknown option ${flag}`);
  for (const path of files) console.log(JSON.stringify({ path, ...summarizeCheckpointTrace(parseJson(await readBytes(path), path)) }));
});
