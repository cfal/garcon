// Computes what the original reports for a Pi CLI it cannot start: the auth
// label and the failure of a single query, for the `spawn_failure` reporting
// of the port. Takes the binary and a directory, and prints both as JSON.
import { runSingleQuery } from '../../../../legacy/server-agents/pi/src/agents/pi/pi-cli.ts';
import { getPiAuthStatus } from '../../../../legacy/server-agents/pi/src/agents/pi/pi-auth.ts';
import { PiModelCatalogService } from '../../../../legacy/server-agents/pi/src/agents/pi/pi-models.ts';
import type { PiConfig } from '../../../../legacy/server-agents/pi/src/config.ts';

const config: PiConfig = {
  binary: () => Bun.argv[2]!,
  homeDirectory: () => Bun.argv[3]!,
  agentDirectoryOverride: () => null,
  sessionDirectoryOverride: () => null,
  isTestEnvironment: () => true,
};
const status = await getPiAuthStatus(new PiModelCatalogService(config));
let failure: string | undefined;
try {
  await runSingleQuery(' fixture prompt \n', {
    projectPath: Bun.argv[3], thinkingMode: 'high', model: 'synthetic/success',
  }, config);
} catch (error) {
  if (!(error instanceof Error)) throw error;
  failure = error.message;
}
process.stdout.write(JSON.stringify({
  status: { authenticated: status.authenticated, canReauth: status.canReauth, label: status.label },
  failure,
}));
