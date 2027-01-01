import type { GarconTestClient } from './garcon-client.js';

export async function addLibraryPrompt(
  client: GarconTestClient,
  alias: string,
  content: string,
  defaultArguments = '',
): Promise<void> {
  const { revision } = await client.get<{ revision: number }>('/api/v1/preambles');
  await client.post('/api/v1/preambles', {
    expectedRevision: revision,
    preamble: {
      enabled: false,
      scope: { type: 'global' },
      title: alias,
      snippetShortName: alias,
      content,
      defaultArguments,
    },
  });
}
