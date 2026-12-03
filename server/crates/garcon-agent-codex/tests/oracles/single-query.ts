import { runSingleQuery } from '../../../../legacy/server-agents/codex/src/agents/codex/app-server/run-single-query.ts';

const [binary, trace, mode] = process.argv.slice(2) as [string, string, string];
let result: unknown;
try {
  const content = await runSingleQuery('Synthetic prompt.\n', {
    model: 'synthetic-model', projectPath: '/synthetic',
    permissionMode: 'bypassPermissions', thinkingMode: mode === 'file' ? 'max' : 'none',
    envOverrides: { GARCON_CODEX_CLI: binary, SYNTHETIC_TRACE: trace, SYNTHETIC_MODE: mode },
    codexConfig: {
      config: { service_tier: 'ultrafast', model_provider: 'synthetic' },
      env: { SYNTHETIC_KEY: 'fixture-value' },
      modelCatalogPath: '/synthetic/models.json',
    },
  });
  result = { content };
} catch (error) {
  result = { error: error instanceof Error ? error.message : String(error) };
}
process.stdout.write(JSON.stringify(result));
