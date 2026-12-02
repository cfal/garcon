import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { AgentExecutionV5, AgentIntegration, AgentProducerBinding, AgentProducerNotification } from '@garcon/server-agent-interface';
import { AgentCallError } from '../../../../legacy/server-agents/interface/src/errors.ts';
import { controllerSafetyDependencies } from '../../../../legacy/server/controller/__tests__/safety-dependencies.ts';
import { AgentDirectory, type ExecutionIntegrationDirectory } from '../../../../legacy/server/controller/agents/directory.ts';
import { AgentRegistry } from '../../../../legacy/server/controller/agents/registry.ts';
import { ApiProviderEndpointResolver } from '../../../../legacy/server/controller/api-providers/endpoint-resolver.ts';
import { ChatRegistry } from '../../../../legacy/server/controller/chats/store.ts';
import { TranscriptAdoptionService } from '../../../../legacy/server/controller/ledger/adoption.ts';
import { transcriptViewId } from '../../../../legacy/server/controller/ledger/contracts.ts';
import { TranscriptLedgerService } from '../../../../legacy/server/controller/ledger/service.ts';
import { TranscriptLedgerStore } from '../../../../legacy/server/controller/ledger/store.ts';
import { IntegrationRegistry } from '../../../../legacy/server/runtime/agents/integration-registry.ts';
import { fixtureIntegration } from './registered-input-oracle.ts';

const CHAT = '1783725900000200';
const REMOTE = '11111111-1111-4111-8111-111111111111';
const VIEW = transcriptViewId('view-1');
const AT = '2026-08-15T00:00:00.000Z';

export async function registeredTurnRunnerTrace(scenario: string) {
  const root = await mkdtemp(join(tmpdir(), 'garcon-turn-runner-'));
  const registry = new ChatRegistry(root);
  const store = new TranscriptLedgerStore(join(root, 'ledger'), { now: () => AT, createViewId: () => VIEW });
  const ledger = new TranscriptLedgerService(store, { now: () => AT, serverInstanceId: 'synthetic' });
  try {
    await registry.init();
    registry.addChat({ id: CHAT, agentId: 'test', executorId: REMOTE, model: 'saved', projectPath: '/project',
      agentOwnershipEpoch: 'epoch-a', agentSettingsById: {}, parentChatId: null, lineage: null });
    const compact = scenario.startsWith('compact');
    const nativeSession = { ownerId: 'test', schemaVersion: 1, value: { id: 'native-session' } };
    if (scenario === 'resume' || (compact && scenario !== 'compact-repair')) {
      registry.updateChat(CHAT, { agentSessionId: 'native-session', ...(compact ? { nativeSession } : {}) });
    }
    const view = ledger.initializeChat(CHAT);
    const effects: unknown[] = [];
    const scope = { executorId: REMOTE, instanceId: 'instance', integrationId: 'test' };
    const fixture = fixtureIntegration(scenario === 'literal');
    const subscribers = new Set<(event: AgentProducerNotification) => void | Promise<void>>();
    const bindings: AgentProducerBinding[] = [];
    const launch = (action: string, req: Parameters<AgentExecutionV5['start']>[0] | Parameters<AgentExecutionV5['resume']>[0], deadline?: number) => {
      effects.push([action, req.runId, req.model, req.prompt, 'agentSessionId' in req ? req.agentSessionId : null,
        req.permissionMode, req.thinkingMode, deadline ?? null]);
      if (scenario === 'launch-unknown' || scenario === 'launch-reconciled') throw new AgentCallError('unknown', 'synthetic lost reply');
      if (scenario === 'launch-rejected') throw new AgentCallError('rejected', 'synthetic refusal');
      return { ...scope, kind: 'execution' as const, id: 'handle' };
    };
    const integration: AgentIntegration = {
      ...fixture,
      descriptor: { ...fixture.descriptor, supportedPermissionModes: ['default'], supportedThinkingModes: ['low'] },
      producers: { ...fixture.producers, scope,
        async bind(request) { effects.push(['bind', request.chatId]); bindings.push(request.binding); },
        subscribe(listener) { subscribers.add(listener); return () => { subscribers.delete(listener); }; },
      },
      execution: { ...fixture.execution, start: async (req, opts) => launch('start', req, opts?.dispatchDeadline),
        resume: async (req, opts) => launch('resume', req, opts?.dispatchDeadline) },
      compaction: compact && scenario !== 'compact-unsupported' ? {
        async compact(req, opts) {
          effects.push(['native', req.nativeSession]);
          return launch('compact', req, opts?.dispatchDeadline);
        },
      } : null,
    };
    const inventory = new IntegrationRegistry({ instances: [integration] });
    const executors: ExecutionIntegrationDirectory = {
      knownIntegration: () => integration, requireIntegration: () => integration, integrationsFor: () => inventory,
      isReady: () => true,
    };
    const aborter = new AbortController();
    class ObservedAdoption extends TranscriptAdoptionService {
      override async ensure(chatId: string) {
        effects.push(['adopt', chatId]);
        if (scenario === 'compact-repair') registry.updateChat(CHAT, { agentSessionId: 'native-session', nativeSession });
        if (scenario === 'compact-cancel') aborter.abort(new DOMException('The operation was aborted.', 'AbortError'));
        return view;
      }
    }
    const adoption = new ObservedAdoption({ registry, ledger, integrations: new AgentDirectory(executors),
      getCarryOverRevision: () => '', loadFrozenPrefix: async () => { throw new Error('unexpected frozen history'); } });
    const agents = new AgentRegistry({
      ...controllerSafetyDependencies(), registry, ledger, adoption, executors,
      endpointResolver: new ApiProviderEndpointResolver(() => []), getCarryOverRevision: () => '',
      async createCarriedContext(input) {
        effects.push(['carryover', input.chatId, input.destinationPrompt, input.transcriptViewId]);
        if (scenario === 'setup-unknown') throw new AgentCallError('unknown', 'synthetic lost reply');
        return { kind: 'no-history' };
      },
      getSettingsExecution: () => { throw new Error('unexpected settings'); }, hasPendingOwnershipTransfer: () => false,
      preambles: { snapshot: () => ({ revision: 0, preambles: [] }) },
      async resolveFileMentions(prompt, path, executor) {
        effects.push(['files', prompt, path, executor]);
        return `resolved: ${prompt}`;
      },
    });
    let error: unknown = null;
    try {
      const ids = { clientRequestId: 'synthetic-request', turnId: 'synthetic-turn' };
      if (compact) {
        await agents.compactSession(CHAT, {
          ...ids,
          ...(scenario === 'compact' ? { instructions: '  focus on api  ' } : {}),
          executionAdmission: { signal: aborter.signal, markStarted: async () => {} },
        });
      } else {
        await agents.runAgentTurn(CHAT, 'synthetic prompt', { ...ids, model: 'override' });
      }
    } catch (e) {
      if (!(e instanceof Error)) throw e;
      error = { message: e.message, outcome: e instanceof AgentCallError ? e.outcome : null };
    }
    if (scenario === 'launch-reconciled') {
      for (const subscriber of subscribers) await subscriber({ binding: bindings[0]!, event: {
        type: 'launch-settled', runId: 'synthetic-turn', error: { code: 'UNAVAILABLE', message: 'worker proved the launch absent' },
      } });
    }
    const terminal = ledger.currentRows(CHAT).find(row => row.kind === 'run-ended')?.error ?? null;
    const outcome = { effects, error, terminal, active: ledger.activeRunId(CHAT), model: registry.getChat(CHAT)?.model };
    return compact ? { ...outcome, hasExecutionSnapshot: Boolean(agents.getActiveTurn(CHAT)?.executionSnapshot) } : outcome;
  } finally {
    ledger.close();
    await registry.flush();
    await rm(root, { force: true, recursive: true });
  }
}
