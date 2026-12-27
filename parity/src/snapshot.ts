import { Database } from 'bun:sqlite';
import { createHash } from 'node:crypto';
import { copyFile, lstat, mkdtemp, readdir, readFile, readlink, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, relative } from 'node:path';
import { stableJsonStringify } from '../../contract/json.js';
import { isV4Ledger, readStoredRows } from '../../integration-tests/support/ledger-v4.js';
import type { ParityDirectories } from './environment.js';
import { CREDENTIAL_GENERATION, anyUuid, uuidNumbering, type DiskNormalizer, type NameUuid } from './normalize.js';
import { isObject, type Json } from './wildcard.js';

type Normalize = (value: Json, nameUuid?: NameUuid) => Json;
type SnapshotDirectories = Pick<ParityDirectories, 'root' | 'configDir' | 'workspaceDir'>;

const SQLITE_MAGIC = Buffer.from('SQLite format 3\0', 'latin1');
const SQLITE_SIDE_CARS = ['-wal', '-shm', '-journal'];

function cell(value: unknown): Json {
  if (typeof value === 'bigint') return Number(value);
  if (value instanceof Uint8Array) return { blob: Buffer.from(value).toString('hex') };
  return value as Json;
}

function assertPackedRowsHaveViews(db: Database): void {
  const orphan = db.query<{ viewSeq: number }, []>(`
    SELECT id >> 32 AS viewSeq FROM (SELECT id FROM transcript_rows UNION ALL SELECT id FROM transcript_blocks)
    WHERE id >> 32 NOT IN (SELECT view_seq FROM transcript_views) LIMIT 1`).get();
  if (orphan) throw new Error(`Ledger rows or blocks belong to missing view sequence ${orphan.viewSeq}`);
}

function ledgerRows(db: Database): unknown[][] {
  assertPackedRowsHaveViews(db);
  const views = db.query<{ viewId: string }, []>('SELECT view_id AS viewId FROM transcript_views').all();
  return views.flatMap(({ viewId }) => readStoredRows(db, viewId).map((row) => [
    row.view_id, row.ordinal, row.kind, row.at, row.client_message_id, row.payload_json,
  ]));
}

function tableRows(db: Database, table: string, ledger: boolean): unknown[][] {
  if (ledger && table === 'transcript_rows') return ledgerRows(db);
  const quoted = `"${table.replaceAll('"', '""')}"`;
  return (db.query(`SELECT * FROM ${quoted}`).all() as unknown[]).map((cells) => Object.values(cells as object));
}

function readDatabase(path: string, normalize: Normalize): Record<string, Json> {
  const db = new Database(path);
  try {
    const schema = db.query('SELECT type, name, tbl_name AS "table", sql FROM sqlite_master').all() as Json[];
    const { user_version: userVersion } = db.query('PRAGMA user_version').get() as { user_version: number };
    const normalizedSchema = normalize(schema) as Json[];
    const ledger = isV4Ledger(db);
    const tables: Record<string, Json> = {};
    for (const row of schema as Array<Record<string, unknown>>) {
      if (row.type !== 'table' || (ledger && row.name === 'transcript_blocks')) continue;
      const name = normalize(String(row.name)) as string;
      const rows = tableRows(db, String(row.name), ledger)
        .map((cells) => cells.map(cell))
        .map((cells) => [JSON.stringify(normalize(cells, anyUuid)), cells] as const)
        .sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0))
        .map(([, cells]) => JSON.stringify(normalize(cells)));
      tables[name] = rows.sort().map((cells) => JSON.parse(cells) as Json);
    }
    return { userVersion, schema: normalizedSchema, tables };
  } finally {
    db.close();
  }
}

function readText(text: string, normalize: Normalize): Record<string, Json> {
  try {
    return { kind: 'json', value: normalize(JSON.parse(text) as Json) };
  } catch {
    return { kind: 'text', value: normalize(text) };
  }
}

function readBytes(bytes: Buffer, mode: string, normalize: Normalize): Json {
  try {
    return { mode, ...readText(new TextDecoder('utf-8', { fatal: true }).decode(bytes), normalize) };
  } catch {
    return { kind: 'binary', mode, sha256: createHash('sha256').update(bytes).digest('hex'), length: bytes.length };
  }
}

interface FileEntry {
  path: string;
  target: string;
  mode: string;
  copy: string;
  sideCars: string[];
  normalize: Normalize;
}

async function readFileEntry({ path, target, mode, copy, sideCars, normalize }: FileEntry): Promise<Json> {
  const bytes = await readFile(target);
  if (!bytes.subarray(0, SQLITE_MAGIC.length).equals(SQLITE_MAGIC)) return readBytes(bytes, mode, normalize);
  for (const suffix of sideCars) await copyFile(`${target}${suffix}`, `${copy}${suffix}`);
  await copyFile(target, copy);
  const beside = sideCars.map((suffix) => normalize(`${path}${suffix}`));
  return { kind: 'sqlite', mode, ...readDatabase(copy, normalize), ...(beside.length > 0 ? { sideCars: beside } : {}) };
}

async function entriesUnder(directory: string, root: string, entries: Map<string, 'directory' | 'leaf'>): Promise<void> {
  entries.set(relative(root, directory), 'directory');
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) await entriesUnder(path, root, entries);
    else entries.set(relative(root, path), 'leaf');
  }
}

type CapturedEntry = { directoryMode: string } | { file: Json };

async function captureEntry(target: string, path: string, copy: string, entries: ReadonlyMap<string, 'directory' | 'leaf'>,
  normalize: Normalize,
): Promise<CapturedEntry> {
  const info = await lstat(target);
  const mode = (info.mode & 0o777).toString(8).padStart(4, '0');
  if (info.isDirectory()) return { directoryMode: mode };
  if (info.isSymbolicLink()) return { file: { kind: 'symlink', target: normalize(await readlink(target)) } };
  if (!info.isFile()) return { file: { kind: 'other' } };
  const sideCars = SQLITE_SIDE_CARS.filter((suffix) => entries.get(`${path}${suffix}`) === 'leaf');
  return { file: await readFileEntry({ path, target, mode, copy, sideCars, normalize }) };
}

function normalizedPath(path: string, name: Json): string {
  if (typeof name !== 'string') throw new Error(`Normalized snapshot path is not a string: ${path}`);
  return name;
}

function findPathUuids(paths: string[], normalize: DiskNormalizer) {
  const byName = new Map<string, Set<string>>();
  const ambiguous = new Set<string>();
  const candidates = paths.map(path => {
    const ids = new Set<string>();
    const name = normalizedPath(path, normalize(path, id => { ids.add(id.toLowerCase()); return anyUuid(id); }));
    const prior = byName.get(name);
    if (prior) {
      for (const id of ids) ambiguous.add(id);
      for (const id of prior) ambiguous.add(id);
    } else {
      byName.set(name, ids);
    }
    return { path, name, ids };
  });
  return { ambiguous, candidates };
}

async function boundSessionIds(workspaceDir: string, normalize: DiskNormalizer): Promise<string[]> {
  const path = join(workspaceDir, 'chats.json');
  const info = await lstat(path).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== 'ENOENT') throw error;
  });
  if (!info?.isFile()) return [];
  const text = await readFile(path, 'utf8');
  let registry: Json;
  try { registry = JSON.parse(text) as Json; } catch { return []; }
  if (!isObject(registry) || !isObject(registry.sessions)) return [];
  const { sessions } = registry;
  return Object.keys(sessions).map(key => [String(normalize(key, anyUuid)), key] as const).sort()
    .flatMap(([, key]) => {
      const chat = sessions[key];
      return isObject(chat) && typeof chat.agentSessionId === 'string' ? [chat.agentSessionId.toLowerCase()] : [];
    });
}

const CREDENTIAL_SETTINGS = ['api-providers.json', 'notifications.json'];

function referencedGenerations(value: Json, out: string[]): void {
  if (Array.isArray(value)) {
    for (const item of value) referencedGenerations(item, out);
    return;
  }
  if (!isObject(value)) return;
  for (const [key, item] of Object.entries(value)) {
    if (key === 'generation' && typeof item === 'string' && CREDENTIAL_GENERATION.test(item)) out.push(item);
    else referencedGenerations(item, out);
  }
}

async function boundCredentialGenerations(configDir: string): Promise<string[]> {
  const generations: string[] = [];
  for (const name of CREDENTIAL_SETTINGS) {
    const text = await readFile(join(configDir, name), 'utf8').catch((error: NodeJS.ErrnoException) => {
      if (error.code !== 'ENOENT') throw error;
    });
    if (text === undefined) continue;
    try { referencedGenerations(JSON.parse(text) as Json, generations); } catch { continue; }
  }
  return generations;
}

async function ambiguousPathUuids(dirs: SnapshotDirectories, paths: string[], normalize: DiskNormalizer,
  capture: (path: string, index: number) => Promise<CapturedEntry>,
): Promise<string[]> {
  const { ambiguous, candidates } = findPathUuids(paths, normalize);
  const ordered: string[] = [];
  if (!ambiguous.size) return ordered;
  const number = (id: string) => ordered.push(id);
  for (const id of await boundSessionIds(dirs.workspaceDir, normalize)) {
    if (ambiguous.delete(id)) number(id);
  }
  for (const id of await boundCredentialGenerations(dirs.configDir)) {
    if (ambiguous.delete(id)) number(id);
  }
  if (ambiguous.size > 1) {
    const fingerprints = new Map([...ambiguous].map(id => [id, [] as string[]]));
    for (const [index, { path, name, ids }] of candidates.entries()) {
      const unbound = [...ids].filter(id => ambiguous.has(id));
      if (!unbound.length) continue;
      const fingerprint = createHash('sha256').update(stableJsonStringify([name, await capture(path, index)])).digest('hex');
      for (const id of unbound) fingerprints.get(id)!.push(fingerprint);
    }
    for (const [, id] of [...fingerprints].map(([id, parts]) => [parts.sort().join(''), id] as const).sort()) number(id);
  } else {
    for (const id of ambiguous) number(id);
  }
  return ordered;
}

export async function diskSnapshot(dirs: SnapshotDirectories, normalize: DiskNormalizer): Promise<Json> {
  const entries = new Map<string, 'directory' | 'leaf'>();
  await entriesUnder(dirs.configDir, dirs.root, entries);
  await entriesUnder(dirs.workspaceDir, dirs.root, entries);
  const files: Record<string, Json> = {};
  const directories: Record<string, string> = {};
  const paths = [...entries.keys()].sort();
  const scratch = await mkdtemp(join(tmpdir(), 'garcon-parity-sqlite-'));
  try {
    const numbering = uuidNumbering();
    const normalized: Normalize = (value, nameUuid = numbering) => normalize(value, nameUuid);
    const ambiguous = await ambiguousPathUuids(dirs, paths, normalize, (path, index) =>
      captureEntry(join(dirs.root, path), path, join(scratch, `identity-${index}`), entries, value => normalize(value, anyUuid)));
    for (const id of ambiguous) numbering(id);
    const numberedFirst = new Set(ambiguous);
    const sortName: NameUuid = id => (numberedFirst.has(id.toLowerCase()) ? numbering(id) : anyUuid(id));
    const names = new Map<string, string>();
    for (const path of paths) {
      const name = normalizedPath(path, normalize(path, sortName));
      const previous = names.get(name);
      if (previous !== undefined) {
        throw new Error(`Disk snapshot paths ${JSON.stringify(previous)} and ${JSON.stringify(path)} normalize to ${JSON.stringify(name)}`);
      }
      names.set(name, path);
    }
    for (const [index, sorted] of [...names.keys()].sort().entries()) {
      const path = names.get(sorted)!;
      const name = normalizedPath(path, normalized(path));
      const captured = await captureEntry(join(dirs.root, path), path, join(scratch, String(index)), entries, normalized);
      if ('directoryMode' in captured) directories[name] = captured.directoryMode;
      else files[name] = captured.file;
    }
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
  return { directories, files };
}
