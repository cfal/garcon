// Computes what the original reports when the installer of a CLI update
// cannot be started: the run that fails. The layout is the fixture of the
// port's test, an npm-installed CLI, and npm is the fixture's own script.
// Takes the fixture root and prints the run as JSON.
import { chmod, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { CliUpdateService } from '../../../../legacy/server-agents/common/src/cli-update/cli-update-service.ts';

const root = Bun.argv[2]!;
const tools = join(root, 'tools');
const npm = join(tools, 'npm');
await writeFile(npm, await readFile(join(import.meta.dir, '../fixtures/vanishing-npm.sh')));
await chmod(npm, 0o755);
const service = new CliUpdateService({
  label: 'Synthetic CLI',
  definition: {
    packageName: '@anthropic-ai/claude-code',
    native: { ownsCommandPath: () => false, args: ['update'] },
  },
  target: async () => ({ command: join(root, 'npm-prefix/bin/claude'), bundled: false }),
  environment: () => ({ PATH: tools, HOME: root }),
  nativeRelease: async () => ({ key: 'native', lookup: async () => null }),
  onUpdated: () => {},
  logger: { debug() {}, info() {}, warn() {}, error() {} },
  now: () => new Date('2026-11-20T00:00:00.000Z'),
});
await service.status({ refresh: false });
await writeFile(join(root, 'vanish'), '');
await service.startUpdate();
const deadline = Date.now() + 10_000;
let status = await service.status({ refresh: false });
while (status.run.state === 'running') {
  if (Date.now() >= deadline) throw new Error('The update did not settle');
  await Bun.sleep(5);
  status = await service.status({ refresh: false });
}
process.stdout.write(JSON.stringify(status.run));
