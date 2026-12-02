import { join } from 'node:path';
import { readFile } from 'node:fs/promises';
import { SettingsStore } from '../../../../legacy/server/controller/settings/store.ts';

const [action, workspace] = Bun.argv.slice(2);
if (!workspace) throw new Error('A workspace directory is required');
const store = new SettingsStore(workspace);
await store.init();
if (action === 'write') {
  const time = '2026-11-28T00:00:00.000Z';
  for (const [id, query] of [['a', 'tag:first'], ['b', 'tag:second'], ['c', 'tag:third']]) {
    await store.addSavedSearch({
      id, title: null, query, showAsSidebarPill: true, showInSidebarMenu: false,
      showInSearchDialog: false, createdAt: time, updatedAt: time,
    });
  }
} else if (action !== 'read') {
  throw new Error(`Unknown saved-search oracle action: ${action}`);
}
console.log(JSON.stringify({
  searches: store.getSavedSearches(),
  disk: (await readFile(join(workspace, 'project-settings.json'), 'utf8')),
}));
