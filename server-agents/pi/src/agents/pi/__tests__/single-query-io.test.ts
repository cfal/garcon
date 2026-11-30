import { expect, it } from 'bun:test';
import { singleQueryIoConformance } from '../../../../../common/src/shared/__tests__/single-query-io-conformance.js';
import { runSingleQuery } from '../pi-cli.js';

const config = {
  binary: () => 'synthetic-pi', sessionDirectoryOverride: () => null,
  agentDirectoryOverride: () => null,
  homeDirectory: () => '/workspace', isTestEnvironment: () => true,
};

singleQueryIoConformance(prompt => runSingleQuery(prompt, { model: 'synthetic-model' }, config));

it('rejects a model value that Pi parses as an agent directory option before spawning', async () => {
  await expect(runSingleQuery('synthetic prompt', { model: '--agent-dir' }, {
    ...config,
    binary: () => { throw new Error('Unexpected Pi spawn'); },
  })).rejects.toThrow('Pi model selection cannot be a CLI option.');
});
