import { expect, spyOn, test } from 'bun:test';
import type { AgentCatalogEntry } from '../../../../../contract/agents.js';
import { GENERATION_UI_SETTING_KEYS } from '../../../../../contract/settings.js';
import {
  resolveGenerationContextsForSelections, resolveSettingsGenerationContexts,
  type GenerationContext, type GenerationDiscoveryAgents, type SettingsGenerationDiscovery,
} from '../generation-config-source.js';
import { resolveEffectiveGenerationConfig, resolveGenerationUiSnapshot } from '../generation-effective.js';
import { resolveAutomaticTitleModelQuery } from '../title-model.js';
import type { UiSettings } from '../types.js';

const CANDIDATES = ['claude', 'codex', 'amp', 'factory'];
const OTHERS = [
  'antigravity', 'cursor', 'pi', 'shell', 'opencode', 'direct-anthropic-compatible',
  'direct-openai-compatible', 'direct-openai-responses-compatible',
];
const MODELS = [{ value: 'synthetic-endpoint', rawModel: 'synthetic-raw', label: 'Synthetic' }];

function entry(id: string, generation: AgentCatalogEntry['generation']): AgentCatalogEntry {
  return {
    id, label: id, kind: 'agent', executionPolicy: 'conversation', selectionLabel: 'Model',
    inputFormatByModel: {}, supportsCompact: false, supportsFork: true, supportsForkAtMessage: true,
    supportsForkWhileRunning: true, supportsUpdateProjectPath: false, supportsSteering: false, supportsImages: false,
    acceptsApiProviderEndpoints: true, supportedProtocols: [], authLoginSupported: false,
    supportedPermissionModes: [], supportedThinkingModes: [], settings: [],
    defaultSettings: { ownerId: id, schemaVersion: 1, values: {} },
    requiresStrictModelDiscovery: false, generation, defaultModel: MODELS[0]!.value, models: MODELS,
  };
}

function source(entries: AgentCatalogEntry[], authMask: number, readyMask: number, reject?: string) {
  const calls = { auth: [] as string[], readiness: [] as string[], catalog: [] as string[] };
  const discovery = {
    localGenerationInventory: () => new Map(entries.map(({ id, generation }) => [id, generation])),
    async getAgentAuthStatusMap(_executorId?: string | null, include?: ReadonlySet<string>) {
      const ids = entries.map(({ id }) => id).filter(id => !include || include.has(id));
      calls.auth.push(...ids);
      if (reject && ids.includes(reject)) throw new Error('synthetic auth rejection');
      return Object.fromEntries(ids.map(id => [id, { authenticated: !!(authMask & (1 << entries.findIndex(entry => entry.id === id))) }]));
    },
    async getAgentReadinessMap(_auth: unknown, _executorId?: string | null, include?: ReadonlySet<string>) {
      const ids = entries.map(({ id }) => id).filter(id => !include || include.has(id));
      calls.readiness.push(...ids);
      return Object.fromEntries(ids.map(id => [id, { ready: !!(readyMask & (1 << entries.findIndex(entry => entry.id === id))) }]));
    },
    async getAgentCatalogEntry(id: string) {
      calls.catalog.push(id);
      return entries.find(entry => entry.id === id) ?? null;
    },
    async getAgentCatalogEntries() {
      calls.catalog.push(...entries.map(({ id }) => id));
      return entries;
    },
  } satisfies SettingsGenerationDiscovery & GenerationDiscoveryAgents;
  return { discovery, calls };
}

function projection(ui: UiSettings, contexts: GenerationContext[]) {
  return GENERATION_UI_SETTING_KEYS.map((key, i) => {
    const { enabled, ...selection } = resolveGenerationUiSnapshot({ persisted: ui[key], ...contexts[i]! }) ?? {};
    return key === 'chatTitle' ? { ...selection, enabled } : selection;
  });
}

const roster = [
  ...CANDIDATES.map((id, priority) => entry(id, { priority, model: `synthetic-${id}` })),
  ...OTHERS.map(id => entry(id, id.startsWith('direct-') || id === 'opencode' ? { priority: 100, model: '' } : null)),
];

test('reduced discovery preserves each generation selection across availability, targets and fallback catalogs', async () => {
  const states = [0, 1, 2, 4, 8, 15];
  const inventories = [roster, roster.filter(entry => !entry.generation), roster.filter(entry => !entry.generation?.model), []];
  const models = [undefined, '', 'synthetic-claude', 'synthetic-raw', 'synthetic-endpoint', 'unknown'];
  const agents = [undefined, 'antigravity', 'claude', 'opencode', 'missing-agent'];
  const warn = spyOn(console, 'warn').mockImplementation(() => {});
  try {
    for (const entries of inventories) for (const auth of states) for (const ready of states) {
      const { discovery } = source(entries, auth, ready);
      for (const agentId of agents) for (const model of models) for (const enabled of [undefined, false, true]) {
        const saved = { agentId, model, enabled, apiProviderId: 'synthetic-profile', modelEndpointId: 'synthetic-endpoint' };
        const ui = { chatTitle: saved, agentSwitchCompaction: saved, commitMessage: saved, promptRefinement: saved };
        const full = await resolveGenerationContextsForSelections(discovery, GENERATION_UI_SETTING_KEYS.map(key => ui[key]));
        const reduced = await resolveSettingsGenerationContexts(discovery, ui);
        expect(projection(ui, reduced)).toEqual(projection(ui, full));
        const { enabled: titleEnabled, source: _source, ...target } = resolveEffectiveGenerationConfig({
          persisted: saved, ...full[0]!,
        });
        const actual = await resolveAutomaticTitleModelQuery(discovery, saved);
        const { signal, timeoutMs, permissionMode, ...selection } = actual ?? {};
        expect(actual ? selection : null).toEqual(titleEnabled && target.agentId && target.model ? target : null);
      }
    }
  } finally {
    warn.mockRestore();
  }
});

test('Auto reads availability only for selectable agents; a manual default reads only its catalog', async () => {
  const before = source(roster, 2, 0);
  await resolveGenerationContextsForSelections(before.discovery, [null, null, null, null]);
  expect(before.calls).toEqual({ auth: [...CANDIDATES, ...OTHERS], readiness: [...CANDIDATES, ...OTHERS],
    catalog: [...CANDIDATES, ...OTHERS] });

  const after = source(roster, 2, 0);
  await resolveSettingsGenerationContexts(after.discovery, {});
  expect(after.calls).toEqual({ auth: CANDIDATES, readiness: CANDIDATES, catalog: [] });
  const saved = source(roster, 2, 0);
  await resolveSettingsGenerationContexts(saved.discovery, {
    chatTitle: { enabled: false, agentId: 'antigravity' },
    agentSwitchCompaction: { agentId: 'antigravity' },
    commitMessage: { agentId: 'antigravity' },
    promptRefinement: { agentId: 'antigravity' },
  });
  expect(saved.calls).toEqual({ auth: [], readiness: [], catalog: ['antigravity'] });
});

test('keeps aggregate auth fallback for a rejected candidate, not an unrelated agent', async () => {
  const ui = {};
  for (const reject of ['antigravity', 'claude']) {
    const { discovery, calls } = source(roster, 2, 0, reject);
    const full = await resolveGenerationContextsForSelections(discovery, [null, null, null, null]);
    const reduced = await resolveSettingsGenerationContexts(discovery, ui);
    expect(projection(ui, full)[0]).toMatchObject({ agentId: 'amp', enabled: false });
    expect(projection(ui, reduced)[0]).toMatchObject(reject === 'antigravity'
      ? { agentId: 'codex', enabled: true } : { agentId: 'amp', enabled: false });
    expect(calls.auth.slice(roster.length)).toEqual(CANDIDATES);
  }
});
