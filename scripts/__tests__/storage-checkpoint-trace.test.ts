import { expect, test } from 'bun:test';
import { checkpointAttribution } from '../storage-checkpoint-trace.js';

function witness() {
  const sample = { scheduledUs: 1000, sentUs: 1100, progressLatencyUs: 29_000,
    appendWitness: { ordinal: 609, httpUs: 17_000, socketUs: 29_800, durableUs: 30_000 } };
  const receipt = { requestId: 'held-1-11-15', ordinal: 609, admittedUs: 1200,
    commitStartedUs: 3000, committedUs: 11_000, registeredUs: 12_500,
    trace: { appendStartedUs: 2000, appendCompletedUs: 12_000, onLoop: true,
      writerSettings: { journalMode: 'wal', synchronous: 1, autoCheckpointPages: 1000, busyTimeoutMs: 5000 },
      walBefore: [0, 996, 0], walAfter: [0, 1002, 1002], checkpointLocks: [{ enteredUs: 4000, exitedUs: 9000 }] } };
  return { sample, receipt };
}

test('matches a timed automatic checkpoint in the same append only when it accounts for the excess', () => {
  const { sample, receipt } = witness();
  expect(checkpointAttribution(sample, receipt, receipt.requestId)).toMatchObject({ overLimit: true, matched: true, autoCheckpointUs: 5000 });
  receipt.trace.checkpointLocks[0]!.exitedUs = 8000;
  expect(checkpointAttribution(sample, receipt, receipt.requestId)).toMatchObject({ overLimit: true, matched: false, autoCheckpointUs: 4000 });
});

test('a different row, a lock outside the commit or a non-stock writer cannot explain a stock overrun', () => {
  const { sample, receipt } = witness();
  expect(() => checkpointAttribution(sample, { ...receipt, ordinal: 608 }, receipt.requestId)).toThrow('different row');
  receipt.trace.checkpointLocks[0] = { enteredUs: 2500, exitedUs: 9000 };
  expect(checkpointAttribution(sample, receipt, receipt.requestId)).toMatchObject({ overLimit: true, matched: false, autoCheckpointUs: 0 });
  receipt.trace.checkpointLocks[0]!.enteredUs = 4000;
  receipt.trace.writerSettings.autoCheckpointPages = 0;
  expect(checkpointAttribution(sample, receipt, receipt.requestId)).toMatchObject({ overLimit: true, matched: false, autoCheckpointUs: 0 });
});
