import { refinePrompt } from '../../../../legacy/server/controller/prompt-refinement/refine-prompt.ts';

type Dependencies = Parameters<typeof refinePrompt>[1];

export async function refinePromptTrace(input: {
  request: Parameters<typeof refinePrompt>[0];
  persisted: unknown;
  reply: string;
  unsafe?: boolean;
}) {
  let query: { prompt: string; executorId: unknown; agentId: string; model: unknown; timeoutMs: unknown } | null = null;
  const agents = {
    getAgentAuthStatusMap: async () => ({}),
    getAgentReadinessMap: async () => ({}),
    getAgentCatalogEntries: async () => [],
    singleQueryRunsToolsWithoutPermission: () => input.unsafe ?? false,
    runSingleQuery: async (prompt, { executorId, agentId, model, timeoutMs }) => {
      query = { prompt, executorId, agentId, model, timeoutMs };
      return input.reply;
    },
  } satisfies Pick<Dependencies['agents'],
    'getAgentAuthStatusMap' | 'getAgentReadinessMap' | 'getAgentCatalogEntries' |
    'singleQueryRunsToolsWithoutPermission' | 'runSingleQuery'>;
  const result = await refinePrompt(input.request, {
    settings: {
      getUiSettings: () => ({ promptRefinement: input.persisted }) as ReturnType<Dependencies['settings']['getUiSettings']>,
    },
    agents: agents as Dependencies['agents'],
    log: { info() {}, warn() {} },
  });
  return { result, query };
}
