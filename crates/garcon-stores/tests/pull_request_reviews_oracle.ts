import { Database } from 'bun:sqlite';
import { rmSync } from 'node:fs';
import { join } from 'node:path';

// Controller tests still invoke this entry point to seed their workspaces.
const [operation, workspace] = process.argv.slice(2);
if (operation !== 'seed' || !workspace) throw new Error('Expected seed and a workspace path');

const path = join(workspace, 'pull-request-reviews.sqlite');
for (const suffix of ['', '-wal', '-shm']) rmSync(`${path}${suffix}`, { force: true });

const db = new Database(path);
try {
  db.exec(await Bun.file(new URL('./fixtures/pull-request-reviews.sql', import.meta.url)).text());
} finally {
  db.close();
}
