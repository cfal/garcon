import { access, constants } from 'node:fs/promises';
import { join } from 'node:path';
import type { AcceptanceScenario } from '../integration-tests/acceptance/catalog.js';

export async function missingPrerequisite({ id, binaries = [] }: AcceptanceScenario, cwd: string): Promise<string | null> {
  for (const binary of binaries) {
    if (binary === 'opencode' && process.platform !== 'linux') return id + ' requires Linux';
    const system = binary === 'git' || binary === 'node';
    const path = system ? Bun.which(binary) : join(cwd, 'node_modules/.bin', binary);
    if (!path || !(await access(path, constants.X_OK).then(() => true, () => false))) {
      const install = system ? 'Install it on PATH.' : 'Run bun install --frozen-lockfile in integration-tests.';
      return id + ' requires ' + binary + '. ' + install;
    }
  }
  return null;
}
