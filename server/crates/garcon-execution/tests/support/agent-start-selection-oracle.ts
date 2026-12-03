import fixture from '../fixtures/agent-start-selection.json';
import { parseGarconStartAgent } from '../../../../../common/garcon-start-agent.ts';
import { StartSelectionError } from '../../../../../common/start-selection.ts';
import { AgentStartSelectionService } from '../../../../legacy/server/controller/agents/agent-start-selection-service.ts';

export function delegatedStartSelectionTrace(attributes: string, overrides: Record<string, unknown>) {
  const command = parseGarconStartAgent(`<garcon-start-agent ref="task" ${attributes}>Synthetic.</garcon-start-agent>`);
  if (!command) throw new Error('Invalid test command');
  const service = new AgentStartSelectionService({
    agents: { getAgentCatalogEntry: async () => null },
    apiProviders: { getCatalog: () => [] },
  });
  try {
    const result = service.resolve(fixture.catalog as Parameters<typeof service.resolve>[0], command,
      fixture.defaults as Parameters<typeof service.resolve>[2],
      { ...fixture.parent, ...overrides } as Parameters<typeof service.resolve>[3]);
    return { result, wire: JSON.stringify(result) };
  } catch (error) {
    if (!(error instanceof StartSelectionError)) throw error;
    return { error: { code: error.code, message: error.message } };
  }
}
