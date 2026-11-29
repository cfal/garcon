import { Database } from 'bun:sqlite';
import { afterEach, describe, expect, test } from 'bun:test';
import { chmod, mkdir, mkdtemp, readdir, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { normalizeValue } from '../normalize.js';
import { DISK_SNAPSHOT, assertScenario } from '../scenario.js';
import { diskSnapshot } from '../snapshot.js';
import type { ParityDirectories } from '../environment.js';
import type { Json } from '../wildcard.js';

const identity = (value: Json): Json => value;
const roots: string[] = [];

type Directories = Pick<ParityDirectories, 'root' | 'configDir' | 'workspaceDir'>;

async function directories(): Promise<Directories> {
  const root = await mkdtemp(join(tmpdir(), 'garcon-parity-snapshot-'));
  roots.push(root);
  const configDir = join(root, 'config');
  const workspaceDir = join(root, 'workspace');
  await mkdir(configDir);
  await mkdir(workspaceDir);
  return { root, configDir, workspaceDir };
}

// A file the harness did not give a mode to takes the host's default, so a
// test that names a mode sets it.
async function write(path: string, contents: string | Uint8Array, mode = 0o644): Promise<void> {
  await writeFile(path, contents, { mode });
  await chmod(path, mode);
}

afterEach(async () => {
  await Promise.all(roots.splice(0).map((path) => rm(path, { recursive: true, force: true })));
});

describe('diskSnapshot', () => {
  test('reads every file under config/ and workspace/ by its kind, sorted by path, with its mode', async () => {
    const dirs = await directories();
    await mkdir(join(dirs.workspaceDir, 'nested'));
    await write(join(dirs.configDir, 'b.json'), '{"b":1,"a":[true,null]}', 0o600);
    await write(join(dirs.configDir, 'a.txt'), 'plain text\n');
    await write(join(dirs.workspaceDir, 'nested', 'data.bin'), new Uint8Array([0xff, 0x00, 0x10]));
    await symlink('../config/b.json', join(dirs.workspaceDir, 'link'));
    const db = new Database(join(dirs.workspaceDir, 'state.sqlite'));
    db.exec('CREATE TABLE items (id TEXT PRIMARY KEY, blob BLOB, n INTEGER)');
    db.query('INSERT INTO items VALUES (?, ?, ?)').run('second', null, 2);
    db.query('INSERT INTO items VALUES (?, ?, ?)').run('first', new Uint8Array([0xde, 0xad]), 1);
    db.close();
    await chmod(join(dirs.workspaceDir, 'state.sqlite'), 0o640);

    expect(await diskSnapshot(dirs, identity)).toEqual({
      files: {
        'config/a.txt': { kind: 'text', mode: '0644', value: 'plain text\n' },
        'config/b.json': { kind: 'json', mode: '0600', value: { b: 1, a: [true, null] } },
        'workspace/link': { kind: 'symlink', target: '../config/b.json' },
        'workspace/nested/data.bin': { kind: 'binary', mode: '0644', length: 3, sha256: 'dfd2c92be8fbaebda905de7533a4705e4276487e5e2d0110dbc52854f1aa6968' },
        'workspace/state.sqlite': {
          kind: 'sqlite', mode: '0640', userVersion: 0,
          schema: [
            { type: 'table', name: 'items', table: 'items', sql: 'CREATE TABLE items (id TEXT PRIMARY KEY, blob BLOB, n INTEGER)' },
            { type: 'index', name: 'sqlite_autoindex_items_1', table: 'items', sql: null },
          ],
          tables: { items: [['first', { blob: 'dead' }, 1], ['second', null, 2]] },
        },
      },
    });
  });

  test('sorts rows and names tables by their normalized text, not by identifiers of the run', async () => {
    const dirs = await directories();
    const db = new Database(join(dirs.configDir, 'state.sqlite'));
    db.exec('CREATE TABLE comments (id TEXT PRIMARY KEY, body TEXT)');
    const later = '00000000-0000-4000-8000-000000000002';
    const earlier = '00000000-0000-4000-8000-000000000001';
    db.query('INSERT INTO comments VALUES (?, ?)').run(later, 'Written first');
    db.query('INSERT INTO comments VALUES (?, ?)').run(earlier, 'Written second');
    const carried: Array<readonly [string, string]> = [[later, '{{second.body.id}}'], [earlier, '{{first.body.id}}']];
    const normalize = (value: Json): Json => normalizeValue(value, { carried });

    const snapshot = await diskSnapshot(dirs, normalize) as { files: Record<string, { tables: Record<string, Json[]> }> };
    expect(snapshot.files['config/state.sqlite']!.tables).toEqual({
      comments: [['{{first.body.id}}', 'Written second'], ['{{second.body.id}}', 'Written first']],
    });
    // Without the names of the responses, the rows would follow the identifiers, which differ from one run to the next.
    expect((await diskSnapshot(dirs, identity) as typeof snapshot).files['config/state.sqlite']!.tables).toEqual({
      comments: [[earlier, 'Written second'], [later, 'Written first']],
    });
    db.close();
  });

  test('reads a database with its write-ahead log from a copy, and leaves both as they were', async () => {
    const dirs = await directories();
    const path = join(dirs.workspaceDir, 'ledger.sqlite');
    const db = new Database(path);
    db.exec('PRAGMA journal_mode = WAL; PRAGMA user_version = 3; CREATE TABLE rows (ord INTEGER PRIMARY KEY, payload TEXT)');
    db.query('INSERT INTO rows VALUES (?, ?)').run(1, 'only in the log');
    // An open connection keeps the log from being checkpointed into the file.
    expect((await readdir(dirs.workspaceDir)).sort()).toEqual(['ledger.sqlite', 'ledger.sqlite-shm', 'ledger.sqlite-wal']);

    const snapshot = await diskSnapshot(dirs, identity) as { files: Record<string, Json> };
    expect(snapshot.files['workspace/ledger.sqlite']).toMatchObject({
      kind: 'sqlite', userVersion: 3, tables: { rows: [[1, 'only in the log']] },
      sideCars: ['workspace/ledger.sqlite-wal', 'workspace/ledger.sqlite-shm'],
    });
    expect((await readdir(dirs.workspaceDir)).sort()).toEqual(['ledger.sqlite', 'ledger.sqlite-shm', 'ledger.sqlite-wal']);
    db.close();
  });

  test('normalizes dynamic paths in SQLite sidecar names and symlink targets', async () => {
    const dirs = await directories();
    const chatId = '1783725900000200';
    const chatDir = join(dirs.workspaceDir, 'ledger', chatId);
    await mkdir(chatDir, { recursive: true });
    const path = join(chatDir, 'state.sqlite');
    const db = new Database(path);
    try {
      db.exec('PRAGMA journal_mode = WAL; CREATE TABLE rows (id INTEGER PRIMARY KEY)');
      await symlink(path, join(dirs.configDir, 'current-ledger'));
      const normalize = (value: Json): Json => normalizeValue(value, {
        carried: [[dirs.workspaceDir, '{{workspaceDir}}'], [chatId, '{{start.body.chatId}}']],
      });
      const snapshot = await diskSnapshot(dirs, normalize) as { files: Record<string, Json> };
      const database = 'workspace/ledger/{{start.body.chatId}}/state.sqlite';
      expect(snapshot.files[database]).toMatchObject({
        sideCars: [`${database}-wal`, `${database}-shm`],
      });
      expect(snapshot.files['config/current-ledger']).toEqual({
        kind: 'symlink', target: '{{workspaceDir}}/ledger/{{start.body.chatId}}/state.sqlite',
      });
    } finally {
      db.close();
    }
  });

  test('holds no file for an empty directory', async () => {
    const dirs = await directories();
    expect(await diskSnapshot(dirs, identity)).toEqual({ files: {} });
  });
});

describe('scenario steps', () => {
  test('cannot take the name of the disk snapshot case', () => {
    const scenario = { name: 's', description: '', steps: [{ name: DISK_SNAPSHOT, http: { method: 'GET', path: '/' } }] };
    expect(() => assertScenario(scenario, 's.json')).toThrow('s.json: disk-snapshot is reserved for the disk snapshot case');
  });

  test('are exactly one of a request, a socket, or a restart', () => {
    const http = { method: 'GET', path: '/' };
    const valid = (steps: unknown[]) => assertScenario({ name: 's', description: '', steps }, 's.json');
    valid([{ name: 'a', http }, { name: 'b', ws: { path: '/ws' } }, { name: 'c', restart: true }]);
    const one = (step: unknown) => expect(() => valid([step])).toThrow('s.json: every step needs a name and exactly one of http, ws, or restart');
    one({ name: 'a' });
    one({ name: 'a', http, restart: true });
    // A restart is true or absent, never false.
    expect(() => valid([{ name: 'a', restart: false }])).toThrow('s.json: a: restart is true or absent');
  });
});
