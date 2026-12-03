import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { CanvasStore } from '../../../../legacy/server/controller/chat-canvas/store.ts';
import { parseCanvasContent } from '../../../../../common/chat-canvas.ts';

const [operation, workspace] = Bun.argv.slice(2);
if (!workspace) throw new Error('A workspace directory is required');
const store = new CanvasStore(workspace);
if (operation === 'write') {
  await store.create('fixture', parseCanvasContent({
    title: 'Original canvas',
    nodes: [{ id: 'box', type: 'box', title: 'Synthetic box', position: { x: -1.5, y: 2 } }],
    connections: [],
  }));
} else if (operation !== 'read') {
  throw new Error(`Invalid oracle operation: ${operation}`);
}
console.log(JSON.stringify({
  canvas: await store.get('fixture'),
  list: await store.list(),
  disk: await readFile(join(workspace, 'chat-canvases', 'fixture.json'), 'utf8'),
}));
