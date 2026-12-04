import { expect, spyOn, test } from 'bun:test';
import type { GenerationDiscoveryAgents, SettingsGenerationDiscovery } from '../generation-config-source.js';
import {
  resolveAutomaticTitleModelQuery, resolveOnDemandTitleModelQuery, TITLE_MODEL_UNAVAILABLE_MESSAGE,
} from '../title-model.js';

test('warns about a missing automatic title model only when generation is enabled', async () => {
  const agents = {
    getAgentAuthStatusMap: async () => ({}),
    getAgentReadinessMap: async () => ({}),
    getAgentCatalogEntries: async () => [],
    localGenerationInventory: () => new Map(),
    getAgentCatalogEntry: async () => null,
  } satisfies GenerationDiscoveryAgents & SettingsGenerationDiscovery;
  const warn = spyOn(console, 'warn').mockImplementation(() => {});
  try {
    expect(await resolveAutomaticTitleModelQuery(agents, {})).toBeNull();
    expect(await resolveAutomaticTitleModelQuery(agents, { enabled: false })).toBeNull();
    expect(await resolveOnDemandTitleModelQuery(agents, { enabled: true })).toBeNull();
    expect(warn).not.toHaveBeenCalled();
    expect(await resolveAutomaticTitleModelQuery(agents, { enabled: true })).toBeNull();
    expect(warn).toHaveBeenCalledWith(expect.any(String), 'chat-title: generation failed:', TITLE_MODEL_UNAVAILABLE_MESSAGE);
  } finally {
    warn.mockRestore();
  }
});
