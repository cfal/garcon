import { runCatalogQuery } from '../../../../legacy/cli/catalog-query.ts';
import type { ListCliCommand } from '../../../../legacy/cli/args.ts';
import catalog from '../fixtures/catalog-query.json' with { type: 'json' };

export async function listCatalog(command: Pick<ListCliCommand, 'resource' | 'agentId' | 'providerId' | 'endpointId' | 'json'>) {
  let result = '';
  await runCatalogQuery({ ...command, kind: 'list', configDir: '/synthetic', runtime: 'controller' }, {
    async getModelCatalog() { return catalog as Awaited<ReturnType<Parameters<typeof runCatalogQuery>[1]['getModelCatalog']>>; },
    async getSettings() { throw new Error('unexpected settings read'); },
    async getPreambles() { throw new Error('unexpected preambles read'); },
  }, { result(text: string) { result = text; } } as Parameters<typeof runCatalogQuery>[2]);
  return result;
}
