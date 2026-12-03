import { readFileSync } from 'node:fs';
import type { AgentCatalogEntry } from '../../../../../common/agents.ts';
import type { GenerationDiscoveryAgents } from '../../../../legacy/server/controller/settings/generation-config-source.ts';
import { resolveTitleModelQuery, type TitleModelUse } from '../../../../legacy/server/controller/settings/title-model.ts';

const catalog: AgentCatalogEntry[] = JSON.parse(readFileSync(
  new URL('../fixtures/generation-discovery-catalog.json', import.meta.url),
  'utf8',
));

export async function titleModelQueryTrace(input: {
  readonly persisted: unknown;
  readonly use: TitleModelUse;
  readonly ready: boolean;
}) {
  const source: GenerationDiscoveryAgents = {
    getAgentAuthStatusMap: async () => ({}),
    getAgentReadinessMap: async () => ({ synthetic: { ready: input.ready } }),
    getAgentCatalogEntries: async () => input.ready ? catalog : [],
  };
  const query = await resolveTitleModelQuery(source, input.persisted, input.use);
  if (!query) return null;
  const { signal, ...projection } = query;
  return { ...projection, aborted: signal.aborted };
}
