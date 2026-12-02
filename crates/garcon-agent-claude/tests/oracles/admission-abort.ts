import assert from 'node:assert/strict';
import { AgentCallError, type AgentHost } from '../../../../legacy/server-agents/interface/src/index.ts';
import { ClaudeCliRuntime } from '../../../../legacy/server-agents/claude/src/agents/claude/claude-cli.ts';
import { ClaudeExecution } from '../../../../legacy/server-agents/claude/src/agents/claude/execution.ts';
import { ClaudeCliVersionProbe } from '../../../../legacy/server-agents/claude/src/agents/claude/cli-version.ts';
import { createClaudeConfig } from '../../../../legacy/server-agents/claude/src/config.ts';
import type { AgentRuntimeStartRequest } from '../../../../legacy/server-agents/common/src/execution/runtime-events.ts';
import { createPathNativeSessionCodec } from '../../../../legacy/server-agents/common/src/native-session/path-native-session.ts';
import { coordinatorTrace } from '../../../garcon-execution/tests/support/coordinator-oracle.ts';

function unexpected(): never {
  throw new Error('Unexpected fixture operation');
}

async function assertCredentialCancellation(message: string, resume: boolean, undelivered: boolean) {
  const abort = new AbortController();
  const entered = Promise.withResolvers<void>();
  const credential = Promise.withResolvers<{ kind: string; value: string }>();
  const logger = { debug() {}, info() {}, warn() {}, error() {} };
  const host = {
    agentId: 'claude',
    scope: { executorId: 'local', instanceId: 'fixture', integrationId: 'claude' },
    migrations: { getVersion: unexpected, read: unexpected, commit: unexpected },
    logger,
    storage: { rootDirectory: '/synthetic', directory: unexpected, claimLegacyWorkspaceDirectory: unexpected },
    environment: { get: unexpected },
    apiProviders: {
      async resolveCredential({ signal }) {
        assert.equal(signal, abort.signal);
        entered.resolve();
        return credential.promise;
      },
    },
  } satisfies AgentHost;
  const runtime = new ClaudeCliRuntime({ binary: unexpected, logger, versionProbe: new ClaudeCliVersionProbe() });
  const claude = new ClaudeExecution(
    host, runtime, createPathNativeSessionCodec('claude'), logger, createClaudeConfig(host.environment),
  );
  const start: AgentRuntimeStartRequest = {
    chatId: 'synthetic-chat', projectPath: '/synthetic', model: 'sonnet',
    permissionMode: 'default', thinkingMode: 'none',
    settings: { ownerId: 'claude', schemaVersion: 1, values: {} },
    endpoint: {
      apiProviderId: 'synthetic-provider', endpointId: 'synthetic-endpoint', providerLabel: 'Synthetic',
      protocol: 'anthropic-messages', baseUrl: 'https://synthetic.invalid', model: 'sonnet', isLocal: false,
      capabilities: null, headers: {}, credential: {
        kind: 'api-provider-endpoint', apiProviderId: 'synthetic-provider', endpointId: 'synthetic-endpoint', revision: 1,
      },
    },
    runId: 'synthetic-turn', prompt: 'synthetic prompt', attachments: [], carriedContext: null,
    admission: { signal: abort.signal, markStarted: unexpected },
  };
  const operation = resume
    ? claude.resume({ ...start, nativeSession: null, agentSessionId: 'synthetic-native' }, unexpected)
    : claude.start(start, unexpected);
  try {
    await Promise.race([entered.promise, operation.then(unexpected)]);
    const reason = new Error(message);
    abort.abort(reason);
    if (undelivered) credential.reject(new AgentCallError('not-dispatched', 'credential read did not run'));
    else credential.resolve({ kind: 'anthropic-api-key', value: 'synthetic' });
    await assert.rejects(operation, error => error === reason);
  } finally {
    await runtime.shutdown();
  }
}

const receipts = [];
for (const scenario of ['admission-stop', 'admission-shutdown', 'admission-deletion'] as const) {
  const [receipt] = (await coordinatorTrace(scenario)).values as [{ error: string; errorCode: string }];
  for (const resume of [false, true]) {
    for (const undelivered of [false, true]) {
      await assertCredentialCancellation(receipt.error, resume, undelivered);
    }
  }
  receipts.push(receipt);
}
console.log(JSON.stringify(receipts));
