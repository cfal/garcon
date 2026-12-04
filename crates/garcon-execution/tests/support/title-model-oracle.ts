import { readFileSync } from 'node:fs';
import type { AgentCatalogEntry } from '../../../../contract/agents.ts';
import type { GenerationDiscoveryAgents, SettingsGenerationDiscovery } from '../../../../legacy/server/controller/settings/generation-config-source.ts';
import {
  resolveAutomaticTitleModelQuery, resolveOnDemandTitleModelQuery, type TitleModelUse,
} from '../../../../legacy/server/controller/settings/title-model.ts';

const catalog: AgentCatalogEntry[] = JSON.parse(readFileSync(
  new URL('../fixtures/generation-discovery-catalog.json', import.meta.url),
  'utf8',
));

export async function titleModelQueryTrace(input: {
  readonly persisted: unknown;
  readonly use: TitleModelUse;
  readonly ready: boolean;
}) {
  const entries = input.ready ? catalog : [];
  const source = {
    getAgentAuthStatusMap: async () => ({}),
    getAgentReadinessMap: async () => ({ synthetic: { ready: input.ready } }),
    getAgentCatalogEntries: async () => entries,
    localGenerationInventory: () => new Map(entries.map(({ id, generation }) => [id, generation])),
    getAgentCatalogEntry: async (id: string) => entries.find(entry => entry.id === id) ?? null,
  } satisfies GenerationDiscoveryAgents & SettingsGenerationDiscovery;
  const query = input.use === 'automatic'
    ? await resolveAutomaticTitleModelQuery(source, input.persisted)
    : await resolveOnDemandTitleModelQuery(source, input.persisted);
  if (!query) return null;
  const { signal, ...projection } = query;
  return { ...projection, aborted: signal.aborted };
}
