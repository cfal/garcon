// Computes what the original reports when a shared leaf cannot start its
// process: the launch of a browser-code sign-in and the connect of the ACP
// transport. Takes a missing name, a missing path and a directory, and prints
// the failures as JSON.

import { AcpClient } from '../../../../legacy/server-agents/common/src/acp/client.ts';
import { garconInitializeParams } from '../../../../legacy/server-agents/common/src/acp/protocol.ts';
import { AcpTransport } from '../../../../legacy/server-agents/common/src/acp/transport.ts';
import { CliLoginController } from '../../../../legacy/server-agents/common/src/auth/cli-login-controller.ts';

const [name, path, root] = Bun.argv.slice(2) as [string, string, string];
const logger = { debug() {}, info() {}, warn() {}, error() {} };
async function failure(run: () => Promise<unknown>) {
  try {
    await run();
    return { failure: null };
  } catch (error) {
    const { code, message } = error as { code?: string; message: string };
    return { failure: { code, message } };
  }
}

const reports = [];
for (const [kind, command] of [['name', name], ['path', path]] as const) {
  const login = new CliLoginController({
    command: () => [command, 'auth', 'login'], mode: 'browser-code', logger,
  });
  const client = new AcpClient(new AcpTransport(), { initialize: garconInitializeParams() });
  reports.push({
    kind,
    login: await failure(() => login.launch()),
    connect: await failure(() => client.connect({ command, args: [], cwd: root, env: {} })),
  });
}
process.stdout.write(JSON.stringify(reports));
