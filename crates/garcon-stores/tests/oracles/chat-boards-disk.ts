import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { ChatBoardStore } from '../../../../legacy/server/controller/chat-boards/store.ts';

const [operation, workspace] = Bun.argv.slice(2);
if (!workspace) throw new Error('A workspace directory is required');
const store = new ChatBoardStore(workspace);
await store.init();
if (operation === 'write') {
  const id = 'ad055ad1-84b9-44ae-83e6-8670941b7d8d';
  await store.createWithGeneratedId('  Original board  ', 0, () => id);
  await store.update({ id, name: 'Original board', columns: [{
    id: '7c464326-f23e-405c-8331-24132fd26a15', name: 'Active', match: 'all', tags: ['current', 'work'],
  }] }, 1);
} else if (operation !== 'read') {
  throw new Error(`Invalid oracle operation: ${operation}`);
}
console.log(JSON.stringify({
  catalog: store.snapshot(),
  disk: await readFile(join(workspace, 'chat-boards.json'), 'utf8'),
}));
