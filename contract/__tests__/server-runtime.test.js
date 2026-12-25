import { expect, test } from 'bun:test';
import { SERVER_RUNTIME_FILENAME, runtimeProofPayload } from '../server-runtime.js';

test('runtime discovery uses the shared filename and a domain-separated proof', () => {
  expect(SERVER_RUNTIME_FILENAME).toBe('runtime.json');
  expect(runtimeProofPayload('instance', 'challenge')).toBe('garcon-runtime-proof-v1\0instance\0challenge');
});
