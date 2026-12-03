import { join } from 'node:path';
import { AcpClient } from '../../../../legacy/server-agents/common/src/acp/client.ts';
import { garconInitializeParams } from '../../../../legacy/server-agents/common/src/acp/protocol.ts';
import { AcpTransport } from '../../../../legacy/server-agents/common/src/acp/transport.ts';
import { CliLoginController } from '../../../../legacy/server-agents/common/src/auth/cli-login-controller.ts';
import { runBoundedCommand } from '../../../../legacy/server-agents/common/src/cli-update/bounded-command.ts';

if (Bun.version !== '1.4.3') throw new Error(`Expected Bun 1.4.3, got ${Bun.version}`);
const root = Bun.argv[2]!;
const env = { PATH: join(root, 'child') };
const logger = { debug() {}, info() {}, warn() {}, error() {} };

async function failure(run: () => Promise<unknown>) {
  try {
    await run();
    return null;
  } catch (error) {
    const { code, message } = error as { code?: string; message: string };
    return { code, message };
  }
}

const reports = [];
for (const command of ['parent-only', 'child-only']) {
  const login = new CliLoginController({
    command: () => [command],
    environment: () => env,
    mode: 'browser-code',
    cwd: root,
    logger,
  });
  const client = new AcpClient(new AcpTransport(), { initialize: garconInitializeParams() });
  reports.push([
    await failure(() => login.launch()),
    await failure(() => client.connect({ command, args: [], cwd: root, env })),
    await failure(() => runBoundedCommand([command], { env, timeoutMs: 1000, maxOutputBytes: 4096 })),
  ]);
  login.stop();
  client.close();
}
process.stdout.write(JSON.stringify(reports));
