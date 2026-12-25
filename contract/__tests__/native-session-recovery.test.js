import { expect, test } from 'bun:test';
import { parseNativeSessionStatus } from '../chat-execution-command-parsing.js';

test('missing requires a complete native session binding', () => {
  const binding = { agentOwnershipEpoch: 'owner', transcriptViewId: 'view', sessionOrdinal: 7 };
  const status = { availability: 'missing', binding };
  expect(parseNativeSessionStatus(status)).toEqual(status);
  expect(parseNativeSessionStatus({ availability: 'unknown', binding: null }).binding).toBeNull();
  for (const invalid of [
    { binding: null },
    { availability: 'absent' },
    { binding: { ...binding, sessionOrdinal: 1.5 } },
    { binding: { ...binding, sessionOrdinal: -1 } },
    { binding: { ...binding, transcriptViewId: '' } },
  ]) {
    expect(() => parseNativeSessionStatus({ ...status, ...invalid })).toThrow();
  }
});
