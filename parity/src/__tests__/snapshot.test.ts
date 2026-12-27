import { Database } from 'bun:sqlite';
import { afterEach, describe, expect, test } from 'bun:test';
import { chmod, mkdir, mkdtemp, readdir, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { diskNormalizer, normalizeValue } from '../normalize.js';
import { compareScenario } from '../report.js';
import { DISK_SNAPSHOT, assertScenario } from '../scenario.js';
import { diskSnapshot } from '../snapshot.js';
import type { ParityDirectories } from '../environment.js';
import type { Json } from '../wildcard.js';
import { V4_LEDGER_FILE, createV4Ledger, insertV4Row, rowId } from '../../../integration-tests/support/ledger-v4.js';

const identity = (value: Json): Json => value;
const roots: string[] = [];

type Directories = Pick<ParityDirectories, 'root' | 'configDir' | 'workspaceDir'>;

async function directories(): Promise<Directories> {
  const root = await mkdtemp(join(tmpdir(), 'garcon-parity-snapshot-'));
  roots.push(root);
  const configDir = join(root, 'config');
  const workspaceDir = join(root, 'workspace');
  for (const directory of [configDir, workspaceDir]) {
    await mkdir(directory, { mode: 0o700 });
    await chmod(directory, 0o700);
  }
  return { root, configDir, workspaceDir };
}

async function write(path: string, contents: string | Uint8Array, mode = 0o644): Promise<void> {
  await writeFile(path, contents, { mode });
  await chmod(path, mode);
}

afterEach(async () => {
  await Promise.all(roots.splice(0).map((path) => rm(path, { recursive: true, force: true })));
});

describe('diskSnapshot', () => {
  test('reads directories and files under config/ and workspace/ by sorted path and mode', async () => {
    const dirs = await directories();
    await mkdir(join(dirs.workspaceDir, 'nested'));
    await chmod(join(dirs.workspaceDir, 'nested'), 0o750);
    await write(join(dirs.configDir, 'b.json'), '{"b":1,"a":[true,null]}', 0o600);
    await write(join(dirs.configDir, 'a.txt'), 'plain text\n');
    await write(join(dirs.workspaceDir, 'nested', 'data.bin'), new Uint8Array([0xff, 0x00, 0x10]));
    await symlink('nested', join(dirs.workspaceDir, 'link'));
    const db = new Database(join(dirs.workspaceDir, 'state.sqlite'));
    db.exec('CREATE TABLE items (id TEXT PRIMARY KEY, blob BLOB, n INTEGER)');
    db.query('INSERT INTO items VALUES (?, ?, ?)').run('second', null, 2);
    db.query('INSERT INTO items VALUES (?, ?, ?)').run('first', new Uint8Array([0xde, 0xad]), 1);
    db.close();
    await chmod(join(dirs.workspaceDir, 'state.sqlite'), 0o640);
    await mkdir(join(dirs.workspaceDir, 'state.sqlite-wal'));
    await chmod(join(dirs.workspaceDir, 'state.sqlite-wal'), 0o700);

    expect(await diskSnapshot(dirs, identity)).toEqual({
      directories: {
        config: '0700',
        workspace: '0700',
        'workspace/nested': '0750',
        'workspace/state.sqlite-wal': '0700',
      },
      files: {
        'config/a.txt': { kind: 'text', mode: '0644', value: 'plain text\n' },
        'config/b.json': { kind: 'json', mode: '0600', value: { b: 1, a: [true, null] } },
        'workspace/link': { kind: 'symlink', target: 'nested' },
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
    expect((await diskSnapshot(dirs, identity) as typeof snapshot).files['config/state.sqlite']!.tables).toEqual({
      comments: [[earlier, 'Written second'], [later, 'Written first']],
    });
    db.close();
  });

  test('sealing preserves the logical snapshot and requires the tail to follow the block', async () => {
    const dirs = await directories();
    const path = join(dirs.workspaceDir, V4_LEDGER_FILE);
    const db = new Database(path);
    createV4Ledger(db);
    db.run("INSERT INTO transcript_views (view_id, status, created_at, content_start_ordinal) VALUES ('view', 'current', 'at', 1)");
    const payloads = ['First sealed row', 'Second sealed row \u03b1', 'Tail row'].map(message =>
      JSON.stringify({ providerMeta: null, value: { detail: {}, message } }));
    for (const [index, payload] of payloads.entries()) {
      insertV4Row(db, 'view', index + 1, { kind: 'notice', at: 'at', clientMessageId: null, value: {} }, payload);
    }
    db.close();
    const before = await diskSnapshot(dirs, identity);
    expect(before).toMatchObject({
      files: {
        [`workspace/${V4_LEDGER_FILE}`]: {
          tables: { transcript_rows: payloads.map((payload, index) => ['view', index + 1, 'notice', 'at', null, payload]) },
        },
      },
    });
    const packed = new Database(path);
    const text = (value: string) => {
      const bytes = Buffer.from(value);
      const length = Buffer.alloc(4);
      length.writeUInt32LE(bytes.length);
      return [length, bytes];
    };
    const sealed = payloads.slice(0, 2);
    const raw = Buffer.concat([
      Buffer.from([1, 2, 0, 0, 0]),
      ...sealed.flatMap(payload => [...text('notice'), ...text('at'), Buffer.from([0]), ...text(payload)]),
    ]);
    packed.run('DELETE FROM transcript_rows WHERE id BETWEEN ? AND ?', [rowId(1, 1), rowId(1, 2)]);
    packed.run('INSERT INTO transcript_blocks (id, end_ordinal, raw_bytes, max_row_bytes, payload_zstd) VALUES (?, 2, ?, ?, ?)',
      [rowId(1, 1), raw.length, Math.max(...sealed.map(payload => Buffer.byteLength(payload))), Bun.zstdCompressSync(raw)]);
    packed.close();
    expect(await diskSnapshot(dirs, identity)).toEqual(before);
    for (const ordinal of [2, 4]) {
      const damaged = new Database(path);
      damaged.run('UPDATE transcript_rows SET id = ?', [rowId(1, ordinal)]);
      damaged.close();
      await expect(diskSnapshot(dirs, identity)).rejects.toThrow('Noncontiguous transcript tail');
    }
  });

  test('reads a v4 ledger logically and refuses rows or blocks left behind by a deleted view', async () => {
    const dirs = await directories();
    const path = join(dirs.workspaceDir, V4_LEDGER_FILE);
    const db = new Database(path);
    createV4Ledger(db);
    db.run("INSERT INTO transcript_views (view_id, status, created_at, content_start_ordinal) VALUES ('view', 'current', 'at', 1)");
    insertV4Row(db, 'view', 1, { kind: 'notice', at: 'at', clientMessageId: null, value: {} }, '{"value":{}}');
    db.close();
    const snapshot = await diskSnapshot(dirs, identity) as { files: Record<string, { tables: Record<string, Json[]> }> };
    expect(snapshot.files[`workspace/${V4_LEDGER_FILE}`]!.tables.transcript_rows).toEqual([
      ['view', 1, 'notice', 'at', null, '{"value":{}}'],
    ]);
    expect(snapshot.files[`workspace/${V4_LEDGER_FILE}`]!.tables.transcript_blocks).toBeUndefined();

    const leak = new Database(path);
    leak.run('INSERT INTO transcript_blocks (id, end_ordinal, raw_bytes, max_row_bytes, payload_zstd) VALUES (?, 1, 1, 1, x\'00\')',
      [rowId(99, 1)]);
    leak.close();
    await expect(diskSnapshot(dirs, identity)).rejects.toThrow('missing view sequence 99');
  });

  test('reads a database with its write-ahead log from a copy, and leaves both as they were', async () => {
    const dirs = await directories();
    const path = join(dirs.workspaceDir, 'ledger.sqlite');
    const db = new Database(path);
    db.exec('PRAGMA journal_mode = WAL; PRAGMA user_version = 3; CREATE TABLE rows (ord INTEGER PRIMARY KEY, payload TEXT)');
    db.query('INSERT INTO rows VALUES (?, ?)').run(1, 'only in the log');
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
      const snapshot = await diskSnapshot(dirs, normalize) as { directories: Record<string, string>; files: Record<string, Json> };
      const database = 'workspace/ledger/{{start.body.chatId}}/state.sqlite';
      expect(snapshot.directories['workspace/ledger/{{start.body.chatId}}']).toBeDefined();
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

  test('replay rejects an empty directory with the wrong mode or a missing empty directory', async () => {
    const dirs = await directories();
    const empty = join(dirs.workspaceDir, 'empty');
    await mkdir(empty, { mode: 0o700 });
    await chmod(empty, 0o700);
    const expected = await diskSnapshot(dirs, identity);
    expect(expected).toEqual({ directories: { config: '0700', workspace: '0700', 'workspace/empty': '0700' }, files: {} });
    const golden = { scenario: 'directories', cases: [{ name: DISK_SNAPSHOT, expected, noise: [] }] };
    const replay = async () => compareScenario(golden, [{
      name: DISK_SNAPSHOT, capture: await diskSnapshot(dirs, identity),
    }], golden.scenario).cases[0]?.difference;
    expect(await replay()).toBeNull();

    await chmod(empty, 0o755);
    expect(await replay()).toMatchObject({ path: '$.directories["workspace/empty"]', expected: '"0700"', actual: '"0755"' });

    await rm(empty, { recursive: true });
    expect(await replay()).toMatchObject({ path: '$.directories["workspace/empty"]', kind: 'missing' });
  });

  test('rejects distinct filesystem entries mapped to the same snapshot path', async () => {
    const dirs = await directories();
    await write(join(dirs.workspaceDir, 'first'), 'first');
    await write(join(dirs.workspaceDir, 'second'), 'second');
    const normalize = (value: Json): Json => typeof value === 'string' && /^workspace\/(first|second)$/.test(value)
      ? 'workspace/collision' : value;
    await expect(diskSnapshot(dirs, normalize)).rejects.toThrow(
      'Disk snapshot paths "workspace/first" and "workspace/second" normalize to "workspace/collision"',
    );
  });

  test.each([true, false])('keeps both UUID-named databases independently comparable (bound=%s)', async (bound) => {
    const leftId = '00000000-0000-4000-8000-000000000001';
    const rightId = '00000000-0000-4000-8000-000000000002';
    const unrelatedId = '00000000-0000-4000-8000-000000000003';
    const make = async (first: string, second: string, includeFirst = true) => {
      const dirs = await directories();
      const normalize = diskNormalizer({
        dirs: { ...dirs, projectDir: join(dirs.root, 'project'), homeDir: join(dirs.root, 'home') },
        origin: 'http://127.0.0.1:1', port: '1', token: '', credentials: { username: 'parity', password: '' }, fixture: [],
      });
      const sessions = join(dirs.workspaceDir, 'sessions');
      await mkdir(sessions);
      const registry = join(dirs.workspaceDir, 'chats.json');
      if (bound) await write(registry, JSON.stringify({
        sessions: { second: { agentSessionId: second }, first: { agentSessionId: first } },
      }));
      else await symlink('..', registry);
      for (const [id, value] of [[first, 'one'], [second, 'two']]) {
        if (!includeFirst && id === first) continue;
        const db = new Database(join(sessions, `${id}.sqlite`));
        db.exec('CREATE TABLE example (value TEXT)');
        db.query('INSERT INTO example VALUES (?)').run(value);
        db.close();
      }
      await write(join(dirs.workspaceDir, `unrelated-${unrelatedId}.txt`), 'untouched');
      return diskSnapshot(dirs, normalize);
    };
    const first = await make(leftId, rightId);
    const second = await make(rightId, leftId);
    expect(second).toEqual(first);
    const { files } = first as { files: Record<string, { tables?: { example: Json[] } }> };
    const one = 'workspace/sessions/{{uuid1}}.sqlite';
    const two = 'workspace/sessions/{{uuid2}}.sqlite';
    expect([files[one]?.tables?.example[0], files[two]?.tables?.example[0]])
      .toEqual(bound ? [['one'], ['two']] : expect.arrayContaining([['one'], ['two']]));
    expect(files['workspace/unrelated-{{uuid3}}.txt']).toBeDefined();
    if (bound) expect(files['workspace/chats.json']).toMatchObject({
      value: { sessions: { first: { agentSessionId: '{{uuid1}}' }, second: { agentSessionId: '{{uuid2}}' } } },
    });
    const golden = { scenario: 'uuid-files', cases: [{ name: DISK_SNAPSHOT, expected: first, noise: [] }] };
    const replay = compareScenario(golden, [{
      name: DISK_SNAPSHOT, capture: await make(leftId, rightId, false),
    }], golden.scenario);
    expect(replay.cases[0]?.difference).not.toBeNull();
  });

  test('numbers UUIDs in one sequence per snapshot, by where they sort and not by their values', async () => {
    const low = '00000000-0000-4000-8000-000000000001';
    const high = 'ffffffff-ffff-4fff-8fff-ffffffffffff';
    const lowRow = '00000000-0000-4000-8000-000000000002';
    const highRow = 'fffffffe-ffff-4fff-8fff-ffffffffffff';
    const make = async (one: string, two: string, rows: [string, string], selected: string) => {
      const dirs = await directories();
      await mkdir(join(dirs.workspaceDir, 'a'));
      await write(join(dirs.workspaceDir, 'a', `${one}.json`), JSON.stringify({ name: 'one' }));
      await write(join(dirs.workspaceDir, 'a', `${two}-backup.json`), JSON.stringify({ name: 'two' }));
      const db = new Database(join(dirs.workspaceDir, 'state.sqlite'));
      db.exec('CREATE TABLE items (id TEXT PRIMARY KEY, name TEXT) WITHOUT ROWID');
      for (const [id, name] of [[rows[0], 'one'], [rows[1], 'two']]) db.query('INSERT INTO items VALUES (?, ?)').run(id, name);
      db.close();
      await write(join(dirs.workspaceDir, 'z-selected.txt'), selected);
      return diskSnapshot(dirs, diskNormalizer({
        dirs: { ...dirs, projectDir: join(dirs.root, 'project'), homeDir: join(dirs.root, 'home') },
        origin: 'http://127.0.0.1:1', port: '1', token: '', credentials: { username: 'parity', password: '' }, fixture: [],
      }));
    };
    const recorded = await make(low, high, [lowRow, highRow], low) as { files: Record<string, { value?: Json; tables?: Json }> };
    expect(await make(high, low, [highRow, lowRow], high)).toEqual(recorded);
    expect(recorded.files['workspace/a/{{uuid1}}-backup.json']?.value).toEqual({ name: 'two' });
    expect(recorded.files['workspace/a/{{uuid2}}.json']?.value).toEqual({ name: 'one' });
    expect(recorded.files['workspace/state.sqlite']?.tables).toEqual({ items: [['{{uuid3}}', 'one'], ['{{uuid4}}', 'two']] });
    expect(recorded.files['workspace/z-selected.txt']?.value).toBe('{{uuid2}}');

    const golden = { scenario: 'uuid-order', cases: [{ name: DISK_SNAPSHOT, expected: recorded as unknown as Json, noise: [] }] };
    const replayed = compareScenario(golden, [{
      name: DISK_SNAPSHOT, capture: await make(high, low, [highRow, lowRow], low),
    }], golden.scenario).cases[0]?.difference;
    expect(replayed).toMatchObject({ path: '$.files["workspace/z-selected.txt"].value', expected: '"{{uuid2}}"', actual: '"{{uuid1}}"' });
  });

  test('numbers credential generations in the order the settings reference them', async () => {
    const low = '0'.repeat(63) + '1';
    const high = 'f'.repeat(64);
    const digest = 'a'.repeat(64);
    const make = async (key: string, header: string, provider: string) => {
      const dirs = await directories();
      const credentials = join(dirs.configDir, 'credentials', 'v1', 'api-providers');
      await mkdir(credentials, { recursive: true, mode: 0o700 });
      await write(join(credentials, `${key}.json`), JSON.stringify({ slot: 'key', provider }), 0o600);
      await write(join(credentials, `${header}.json`), JSON.stringify({ slot: 'header', provider }), 0o600);
      await write(join(dirs.configDir, 'api-providers.json'), JSON.stringify({
        apiKeyCredential: { generation: key }, headerCredentials: { 'x-synthetic': { generation: header } }, digest,
      }));
      return diskSnapshot(dirs, diskNormalizer({
        dirs: { ...dirs, projectDir: join(dirs.root, 'project'), homeDir: join(dirs.root, 'home') },
        origin: 'http://127.0.0.1:1', port: '1', token: '', credentials: { username: 'parity', password: '' }, fixture: [],
      }));
    };
    const recorded = await make(low, high, 'random-a') as { files: Record<string, { value?: Json }> };
    expect(await make(high, low, 'random-a')).toEqual(recorded);
    const { files } = recorded;
    expect(files['config/credentials/v1/api-providers/{{uuid1}}.json']?.value).toEqual({ slot: 'key', provider: 'random-a' });
    expect(files['config/credentials/v1/api-providers/{{uuid2}}.json']?.value).toEqual({ slot: 'header', provider: 'random-a' });
    expect(files['config/api-providers.json']?.value).toEqual({
      apiKeyCredential: { generation: '{{uuid1}}' },
      digest,
      headerCredentials: { 'x-synthetic': { generation: '{{uuid2}}' } },
    });
    for (const provider of ['random-b', 'random-c']) {
      const other = await make(high, low, provider) as { files: Record<string, { value?: Json }> };
      expect((other.files['config/credentials/v1/api-providers/{{uuid1}}.json']?.value as { slot: string }).slot).toBe('key');
    }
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
    expect(() => valid([{ name: 'a', restart: false }])).toThrow('s.json: a: restart is true or absent');
  });

  test('rejects raw server environment settings', () => {
    const server = { environment: { PATH: '/untrusted' } };
    expect(() => assertScenario({ name: 's', description: '', server, steps: [] }, 's.json'))
      .toThrow('s.json: server.environment is not supported');
  });
});
