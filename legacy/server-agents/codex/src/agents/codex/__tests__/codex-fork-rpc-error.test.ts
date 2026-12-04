import { expect, test } from 'bun:test';
import { AgentIntegrationError } from '@garcon/server-agent-interface';
import { CodexAppServerRpcError } from '../app-server/client.js';
import { classifyCodexForkRpcError } from '../codex-forking.js';

const SOURCE = '00000000-0000-4000-8000-000000000001';
const MESSAGE = `failed to prepare paginated fork: thread-store internal error: thread history projection for ${SOURCE} is behind durable rollout`;

test('classifies only the pinned pre-child projection error for the requested source', () => {
  for (const atPoint of [true, false]) {
    const classify = (error: unknown) => classifyCodexForkRpcError(error, SOURCE, atPoint);
    const result = classify(new CodexAppServerRpcError(MESSAGE, -32603));
    expect(result).toBeInstanceOf(AgentIntegrationError);
    expect(result).toMatchObject(atPoint
      ? { code: 'TRANSCRIPT_UNAVAILABLE', retryable: true, details: { nativeForkReason: 'not-settled' } }
      : { code: 'SOURCE_REVISION_CHANGED', retryable: true });
    for (const error of [
      new CodexAppServerRpcError(MESSAGE, -32600),
      new CodexAppServerRpcError(MESSAGE.replace(SOURCE, '00000000-0000-4000-8000-000000000002'), -32603),
      new CodexAppServerRpcError(`${MESSAGE}: unknown cause`, -32603),
      new CodexAppServerRpcError('failed to prepare paginated fork: thread-store internal error: disk error', -32603),
      new Error(MESSAGE),
    ]) {
      expect(classify(error)).toBe(error);
    }
  }
});
