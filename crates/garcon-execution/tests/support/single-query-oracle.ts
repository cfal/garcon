import { DomainError } from '../../../../legacy/server/common/domain-error.ts';
import { AgentDirectory, type ExecutionIntegrationDirectory } from '../../../../legacy/server/controller/agents/directory.ts';
import { AgentEventBus } from '../../../../legacy/server/controller/agents/event-bus.ts';
import { AgentRuntimeRouter, type AgentRuntimeRouterOptions } from '../../../../legacy/server/controller/agents/runtime-router.ts';
import { ApiProviderEndpointResolver } from '../../../../legacy/server/controller/api-providers/endpoint-resolver.ts';
import { integrationFixture } from '../../../../legacy/server/remote/__tests__/integration-fixture.ts';
import { IntegrationRegistry } from '../../../../legacy/server/runtime/agents/integration-registry.ts';

const REMOTE = '11111111-1111-4111-8111-111111111111';

export async function singleQueryTrace(scenario: string, timeoutMs: number) {
  const providers = ['local', REMOTE].map((id) => integrationFixture('/test-project', id));
  const registries = new Map(providers.map(({ scope, integration }) =>
    [scope.executorId, new IntegrationRegistry({ instances: [integration] })]));
  const effects: unknown[] = [];
  for (const { scope, hooks } of providers) {
    hooks.query = async ({ prompt, model, thinkingMode, timeoutMs, settings, endpoint }) => {
      effects.push([scope.executorId, prompt, model, thinkingMode, timeoutMs ?? null, settings, endpoint]);
      return 'query result';
    };
  }
  const directory = new AgentDirectory({
    isReady: (id) => id !== REMOTE || scenario !== 'offline',
    knownIntegration: ({ executorId, agentId }) => registries.get(executorId)?.get(agentId) ?? null,
    integrationsFor(id) {
      const registry = registries.get(id);
      if (!registry || (id === REMOTE && scenario === 'offline')) {
        throw new DomainError('EXECUTOR_UNAVAILABLE', 'Executor unavailable', 503, true);
      }
      return registry;
    },
    requireIntegration({ executorId, agentId }) { return this.integrationsFor(executorId).require(agentId); },
  } satisfies ExecutionIntegrationDirectory);
  const router = new AgentRuntimeRouter({
    directory,
    events: new AgentEventBus(),
    ledger: { subscribe() {}, subscribeRunAbandoned() {} },
    endpointResolver: new ApiProviderEndpointResolver(() => [], () => []),
    hasPendingOwnershipTransfer: () => false,
  } as AgentRuntimeRouterOptions);
  try {
    const result = await router.runSingleQuery('synthetic query', {
      agentId: 'test',
      executorId: scenario === 'local' ? undefined : REMOTE,
      model: scenario === 'local' ? 'synthetic-model' : undefined,
      thinkingMode: scenario === 'local' ? 'medium' : 'high',
      timeoutMs,
    });
    return { result, effects };
  } catch (error) {
    if (!(error instanceof DomainError)) throw error;
    return { error: { code: error.code, message: error.message }, effects };
  }
}
