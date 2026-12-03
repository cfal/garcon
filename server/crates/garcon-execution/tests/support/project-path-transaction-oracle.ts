import { AgentIntegrationError, type AgentIntegrationErrorCode, type AgentNativeSessionRef } from '../../../../legacy/server-agents/interface/src/index.ts';
import { runProjectPathUpdateTransaction } from '../../../../legacy/server/controller/agents/project-path-update-transaction.ts';

const native = (id: string) => ({ ownerId: 'test', schemaVersion: 1, value: { id } });

export async function projectPathTransactionTrace(mode: string) {
  const effects: unknown[] = [];
  let warnings = 0;
  const logger = {
    debug() {}, info() {}, error() {},
    warn() { warnings++; },
  };
  const preparation = {
    ...(mode === 'prepared' ? { nativeSession: native('relocated') } : {}),
    ...(mode === 'cleared' ? { nativeSession: null } : {}),
    async commit() {
      effects.push('commit');
      if (mode === 'cleanup-failed') throw new Error('synthetic cleanup failure');
    },
    async rollback() {
      effects.push('rollback');
      if (mode === 'double-failure' || mode === 'missing-rollback-failed') {
        throw new Error('synthetic rollback failure');
      }
    },
  };
  try {
    const result = await runProjectPathUpdateTransaction<string>({
      chatId: 'synthetic-chat',
      agentId: 'test',
      fallbackNativeSession: mode === 'fallback-absent' ? undefined : native('fallback'),
      async prepare() {
        effects.push('prepare');
        if (mode === 'untyped') throw new Error('synthetic preparation failure');
        if (mode.startsWith('prepare:')) {
          throw new AgentIntegrationError(mode.slice(8) as AgentIntegrationErrorCode,
            'synthetic preparation failure', true);
        }
        return mode === 'no-preparation' ? undefined : preparation;
      },
      async persist(session: AgentNativeSessionRef | null | undefined) {
        effects.push(['persist', session === undefined ? 'absent' : session]);
        if (mode === 'missing' || mode === 'missing-rollback-failed') return null;
        if (mode === 'persist-failed' || mode === 'double-failure') {
          throw new Error('synthetic persistence failure');
        }
        return 'updated';
      },
      publish(result) {
        effects.push(['publish', result]);
        if (mode === 'publish-failed') throw new Error('synthetic publication failure');
      },
      logger,
    });
    return { result, effects, warnings };
  } catch (error) {
    const failure = error as Error & { code?: string; status?: number; retryable?: boolean };
    const cause = failure.cause;
    return { error: {
      code: failure.code ?? null, message: failure.message, status: failure.status ?? null,
      retryable: failure.retryable ?? null, cause: cause instanceof Error ? cause.message : null,
      causeErrors: cause instanceof AggregateError ? cause.errors.map(error => error.message) : [],
    }, effects, warnings };
  }
}
