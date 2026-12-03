import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { SettingsStore } from '../../../../legacy/server/controller/settings/store.ts';

const [action, workspace] = Bun.argv.slice(2);
if (!workspace) throw new Error('A workspace directory is required');
const store = new SettingsStore(workspace);
await store.init();
if (action === 'write') {
  const createdAt = '2026-11-28T00:00:00.000Z';
  const filter = { textTokens: ['review'], tags: [], agents: [], models: [] };
  await store.addFolder({ id: 'first', name: 'Keep', filter, createdAt });
  await store.addFolder({ id: 'second', name: 'Remove', filter, createdAt });
} else if (action !== 'read') {
  throw new Error(`Unknown folder oracle action: ${action}`);
}
console.log(JSON.stringify({
  folders: store.getFolders(),
  disk: await readFile(join(workspace, 'project-settings.json'), 'utf8'),
}));
