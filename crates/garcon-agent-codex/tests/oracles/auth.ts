import { getCodexAuthStatus } from '../../../../legacy/server-agents/codex/src/agents/codex/codex-auth.ts';

const home = process.argv[2]!;
const result = await getCodexAuthStatus({
  home: () => home,
  codexApiKey: () => null,
  packageVersion: () => '0.1.0',
  openAiBaseUrl: () => null,
  openAiApiKey: () => process.env.SYNTHETIC_MODE === 'configured-key' ? 'synthetic-key' : null,
}, { timeoutMs: Number(process.argv[3]) }).then(
  status => ({ status }),
  error => ({ error: { code: error.code, message: error.message, retryable: error.retryable } }),
);
process.stdout.write(JSON.stringify(result));
