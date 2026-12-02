import { AgentIntegrationError } from '../../../../legacy/server-agents/interface/src/index.ts';
import { AgentRuntimeRouter } from '../../../../legacy/server/controller/agents/runtime-router.ts';
import { createRuntimeTranscriptFixture } from '../../../../legacy/server/controller/agents/__tests__/runtime-router-test-fixture.js';
import { createProducerFixture } from '../../../../legacy/server/controller/agents/__tests__/producer-fixture.ts';

const SOURCE = '1783725900000200';
const TARGET = '1783725900000201';
const scope = {
  executorId: '11111111-1111-4111-8111-111111111111',
  instanceId: 'instance',
  integrationId: 'test',
};

export async function runtimeForkTrace(mode: string) {
  const effects: unknown[] = [];
  let instanceId = scope.instanceId;
  let scopeReads = 0;
  const producers = {
    ...createProducerFixture().producers,
    get scope() {
      if (++scopeReads === 2 && mode === 'switch-before-fork') instanceId = 'replacement';
      return { ...scope, instanceId };
    },
  };
  const entry = {
    agentId: 'test',
    executorId: scope.executorId,
    agentSessionId: 'source',
    agentOwnershipEpoch: 'owner',
    projectPath: '/project',
    model: 'synthetic-model',
    permissionMode: 'default',
    thinkingMode: 'none',
  };
  const integration = {
    descriptor: { id: 'test', supportedPermissionModes: ['default'], supportedThinkingModes: ['none'] },
    settings: {
      parse: (settings: unknown) => settings,
      defaults: () => ({ ownerId: 'test', schemaVersion: 3, values: {} }),
    },
    producers,
    forking: mode === 'no-facet' ? null : {
      async fork(request: { chatId: string; source: { chatId: string }; providerMeta: unknown },
        options: { expectedScope: typeof scope }) {
        effects.push(['fork', request.chatId, request.source.chatId, request.providerMeta,
          options.expectedScope]);
        switch (mode) {
          case 'unsupported':
            throw new AgentIntegrationError('OPERATION_UNSUPPORTED', 'unsupported', false);
          case 'revision':
            throw new AgentIntegrationError('SOURCE_REVISION_CHANGED', 'source changed', true);
          case 'unavailable':
            throw new AgentIntegrationError('TRANSCRIPT_UNAVAILABLE', 'unavailable', false);
          case 'not-settled':
          case 'source-missing':
            throw new AgentIntegrationError('TRANSCRIPT_UNAVAILABLE', 'unavailable', true,
              { nativeForkReason: mode });
          case 'discard':
          case 'stale-discard':
            return { kind: 'materialized', session: {
              agentSessionId: 'forked', nativeSession: null, nativeSeedReceipt: null,
            } };
          default:
            return { kind: 'unmaterialized' };
        }
      },
      async discard(session: { agentSessionId: string }, _signal: AbortSignal,
        options: { expectedScope: typeof scope }) {
        effects.push(['discard', session.agentSessionId, options.expectedScope]);
      },
    },
  };
  const transcript = createRuntimeTranscriptFixture();
  const options = {
    ...transcript,
    directory: { get: () => integration, require: () => integration },
    endpointResolver: {
      resolveSelection: () => ({ model: entry.model, isLocal: false }),
      resolveEndpointReference: () => null,
    },
    getCarryOverRevision: () => '',
  };
  const router = new AgentRuntimeRouter(options as unknown as ConstructorParameters<typeof AgentRuntimeRouter>[0]);
  const request = {
    sourceSession: entry, sourceChatId: SOURCE, targetChatId: TARGET,
    signal: new AbortController().signal,
    ...(mode === 'whole' ? {} : { messageOrdinal: mode === 'bad-ordinal' ? 0 : 1 }),
    ...(mode === 'point' ? { providerMeta: { entryId: 'point' } } : {}),
  };
  const failure = (error: unknown) => {
    const typed = error as Error & { code: string; status?: number; retryable?: boolean };
    return { code: typed.code, message: typed.message, status: typed.status ?? null,
      retryable: typed.retryable ?? null };
  };
  try {
    const result = await router.forkAgentSession(request as Parameters<typeof router.forkAgentSession>[0]);
    let cleanupError = null;
    if (result?.kind === 'materialized') {
      if (mode === 'stale-discard') instanceId = 'replacement';
      try { await router.discardForkedAgentSession(result.cleanup); }
      catch (error) { cleanupError = failure(error); }
    }
    return { result, cleanupError, effects };
  } catch (error) {
    return { error: failure(error), effects };
  }
}
