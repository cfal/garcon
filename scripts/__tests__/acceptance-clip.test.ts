import { expect, test } from 'bun:test';
import { checkWebmLength } from '../../integration-tests/acceptance/webm.js';

test('rejects empty and truncated Playwright recordings even with intact metadata', () => {
  const segment = Buffer.from('18538067010000000000000411223344', 'hex');
  checkWebmLength(segment);
  for (let end = 0; end < segment.length; end++) {
    expect(() => checkWebmLength(segment.subarray(0, end))).toThrow();
  }
});

test('rejects zero-filled media even when the segment length is intact', () => {
  const bytes = Buffer.alloc(16_384, 1);
  bytes.writeUInt32BE(0x18538067, 0);
  bytes.writeBigUInt64BE((1n << 56n) + BigInt(bytes.length - 12), 4);
  checkWebmLength(bytes);
  for (const start of [4096, 8192]) {
    expect(() => checkWebmLength(Buffer.from(bytes).fill(0, start, start + 8192))).toThrow();
  }
});
