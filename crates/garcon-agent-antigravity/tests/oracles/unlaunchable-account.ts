import { createAntigravityConfig } from '../../../../legacy/server-agents/antigravity/src/config.ts';
import { createAntigravityAccount } from '../../../../legacy/server-agents/antigravity/src/agents/antigravity/antigravity-account.ts';

const binary = Bun.argv[2]!;
const logger = { debug() {}, info() {}, warn() {}, error() {} };
const reports = [];
for (const method of ['oauth-personal', 'gemini-api-key', 'invalid-method']) {
  const environment = {
    GARCON_ANTIGRAVITY_BINARY: binary,
    GARCON_ANTIGRAVITY_AUTH_METHOD: method,
    GEMINI_API_KEY: 'test-key',
  };
  const account = createAntigravityAccount(createAntigravityConfig({
    get: name => environment[name as keyof typeof environment],
  }), logger);
  try {
    const signal = AbortSignal.timeout(3000);
    const { authenticated, canReauth, detail } = await account.auth.status(signal);
    const login = method === 'oauth-personal'
      ? await account.auth.launchLogin().then(
        () => null,
        (error: { code: string; message: string }) => ({ code: error.code, message: error.message }),
      )
      : null;
    reports.push({ authenticated, canReauth, detail, login });
  } finally {
    account.stop();
  }
}
process.stdout.write(JSON.stringify(reports));
