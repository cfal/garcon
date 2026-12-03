import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { AgentIntegration } from '@garcon/server-agent-interface';
import { UserMessage } from '../../../../../common/chat-types.ts';
import type { Preamble } from '../../../../../common/preambles.ts';
import { DomainError } from '../../../../legacy/server/common/domain-error.ts';
import { controllerSafetyDependencies, localIntegrationDirectory } from '../../../../legacy/server/controller/__tests__/safety-dependencies.ts';
import { createProducerFixture } from '../../../../legacy/server/controller/agents/__tests__/producer-fixture.ts';
import { AgentDirectory } from '../../../../legacy/server/controller/agents/directory.ts';
import { AgentRegistry } from '../../../../legacy/server/controller/agents/registry.ts';
import { ApiProviderEndpointResolver } from '../../../../legacy/server/controller/api-providers/endpoint-resolver.ts';
import { ChatRegistry } from '../../../../legacy/server/controller/chats/store.ts';
import { TranscriptAdoptionService } from '../../../../legacy/server/controller/ledger/adoption.ts';
import { transcriptViewId } from '../../../../legacy/server/controller/ledger/contracts.ts';
import { TranscriptLedgerService } from '../../../../legacy/server/controller/ledger/service.ts';
import { TranscriptLedgerStore } from '../../../../legacy/server/controller/ledger/store.ts';
import { IntegrationRegistry } from '../../../../legacy/server/runtime/agents/integration-registry.ts';

const CHAT = '1783725900000200';
const AT = '2026-08-15T00:00:00.000Z';
const VIEW = transcriptViewId('synthetic-view');
const PREAMBLE = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const BOUNDARY = { kind: 'new-chat', ownershipEpoch: 'epoch-a' } as const;

export function fixtureIntegration(literal: boolean): AgentIntegration {
  const producer = createProducerFixture();
  return {
    descriptor: {
      id: 'test', label: 'Test', icon: null, supportedPermissionModes: [], supportedThinkingModes: [],
      supportsImages: false, supportsProjectPathUpdate: false, requiresNativePathForProjectPathUpdate: false,
      supportedEndpointProtocols: [], configuration: [],
    },
    execution: {
      start: async () => producer.reference('execution'), resume: async () => producer.reference('execution'),
      abort: async () => false, runningSessions: async () => [],
    },
    producers: producer.producers, permissions: { respond: async () => {} },
    catalog: { snapshot: async () => ({ models: [], defaultModel: '', requiresStrictModelDiscovery: false, generation: null }) },
    settings: {
      describe: () => [], defaults: () => ({ ownerId: 'test', schemaVersion: 1, values: {} }),
      parse: value => value, migrate: async value => value, applyPatch: value => value,
    },
    lifecycle: { start: async () => {}, stop: async () => {}, migrateOwnedStorage: async () => {} },
    migration: {
      translateLegacyModel: async ({ model }) => model, translateLegacyNativeSession: async () => null,
      translateLegacySettings: async () => null,
    },
    attachments: null, literalExecution: literal ? { selectionLabel: 'Mode', inputFormatByModel: { 'notes-markdown': 'markdown' } } : null,
    readiness: null, auth: null, commands: null, compaction: null, forking: null, steering: null, endpoints: null,
    singleQuery: null, legacyHistoryImport: null, nativeHistoryImport: null, nativeActivity: null,
    nativeSessions: null, configurationValidation: null, sessionConfiguration: null, projectPathUpdates: null,
    usageHistory: null, cliUpdates: null,
  };
}

export async function registeredInputTrace(scenario: string) {
  const root = await mkdtemp(join(tmpdir(), 'garcon-registered-input-'));
  const registry = new ChatRegistry(root);
  const store = new TranscriptLedgerStore(join(root, 'ledger'), { now: () => AT, createViewId: () => VIEW });
  const ledger = new TranscriptLedgerService(store, { now: () => AT, serverInstanceId: 'synthetic' });
  try {
    await registry.init();
    const armed = ['boundary', 'slash', 'repair', 'literal'].includes(scenario);
    registry.addChat({ id: CHAT, agentId: 'test', model: 'notes', projectPath: '/project', agentOwnershipEpoch: 'epoch-a',
      agentSettingsById: {}, preambleSelection: { revision: 0, orderedPreambleIds: [PREAMBLE] }, parentChatId: null, lineage: null });
    if (armed) registry.updateChat(CHAT, { pendingPreambleBoundary: BOUNDARY });
    if (scenario !== 'missing-view') ledger.initializeChat(CHAT);

    const integrations = new IntegrationRegistry({ instances: [fixtureIntegration(scenario === 'literal')] });
    const executors = localIntegrationDirectory(integrations);
    const effects: string[] = [];
    const preamble: Preamble = {
      id: PREAMBLE, enabled: false, title: 'Synthetic preamble', content: 'synthetic body', scope: { type: 'global' },
      agentIds: [], tagFilter: { mode: 'any', tags: [] }, createdAt: AT, updatedAt: AT,
    };
    class ObservedAdoption extends TranscriptAdoptionService {
      override async ensure(chatId: string) {
        effects.push('adopt');
        return super.ensure(chatId);
      }
    }
    const adoption = new ObservedAdoption({ registry, ledger, integrations: new AgentDirectory(executors),
      getCarryOverRevision: () => '', loadFrozenPrefix: async () => { throw new Error('unexpected frozen history'); } });
    const agents = new AgentRegistry({
      ...controllerSafetyDependencies(), registry, ledger, adoption, executors,
      endpointResolver: new ApiProviderEndpointResolver(() => []), getCarryOverRevision: () => '',
      createCarriedContext: async () => { throw new Error('unexpected carryover'); },
      getSettingsExecution: () => { throw new Error('unexpected settings'); },
      hasPendingOwnershipTransfer: () => scenario === 'ownership',
      preambles: { snapshot: () => { effects.push('preambles'); return { revision: 0, preambles: [preamble] }; } },
      resolveFileMentions: async command => command,
    });
    const options = {
      clientRequestId: 'synthetic-request', clientMessageId: 'synthetic-input',
      turnId: scenario === 'missing-turn' ? undefined : 'synthetic-turn',
      commandType: scenario === 'compact' ? 'agent-compact' as const : scenario === 'steer' ? 'steer' as const : 'agent-run' as const,
      model: scenario === 'literal' ? 'notes-markdown' : undefined,
      transcriptViewId: scenario === 'stale' ? 'other-view' : undefined,
    };
    const message = new UserMessage(AT, scenario === 'slash' ? ' /help' : 'synthetic input', undefined,
      scenario === 'literal' || scenario === 'forged' ? { contentMode: 'literal', contentFormat: 'plain' } : undefined);
    const results: boolean[] = [];
    let error: unknown = null;
    try {
      if (scenario === 'boundary' || scenario === 'ownership') results.push((await agents.admitInput(CHAT, message, options)).inserted);
      else results.push(agents.admitQueuedInput(CHAT, message, options).inserted);
      if (scenario === 'repair') {
        registry.updateChat(CHAT, { pendingPreambleBoundary: BOUNDARY });
        results.push(agents.admitQueuedInput(CHAT, message, options).inserted);
      }
      if (scenario === 'conflict') agents.admitQueuedInput(CHAT, new UserMessage(AT, 'different input'), options);
      if (scenario === 'discard') agents.discardPreparedInput(CHAT, options.clientMessageId);
    } catch (e) {
      if (!(e instanceof Error)) throw e;
      error = { name: e.name, message: e.message, code: e instanceof DomainError ? e.code : null };
    }
    const rows = ledger.existingCurrentView(CHAT) ? ledger.currentRows(CHAT) : [];
    const input = rows.find(row => row.kind === 'user-input');
    return { results, error, effects, kinds: rows.map(row => row.kind),
      pending: registry.getChat(CHAT)?.pendingPreambleBoundary ?? null,
      mode: input?.detail.message.metadata?.contentMode ?? null, format: input?.detail.message.metadata?.contentFormat ?? null,
      prepared: ledger.takePreparedInput(CHAT, options.clientMessageId)?.providerPrefix ?? null };
  } finally {
    ledger.close();
    await registry.flush();
    await rm(root, { force: true, recursive: true });
  }
}
