import { Database } from 'bun:sqlite';
import { createHash } from 'node:crypto';
import { copyFile, lstat, mkdtemp, readdir, readFile, readlink, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, relative } from 'node:path';
import type { ParityDirectories } from './environment.js';
import type { Json } from './wildcard.js';

// What config/ and workspace/ hold once the server has stopped. A response
// only shows what a route answers; this shows what it wrote. Every value
// passes through `normalize` first, so a row is sorted by what the recording
// shows, not by an identifier that differs from one run to the next.

type Normalize = (value: Json) => Json;

const SQLITE_MAGIC = Buffer.from('SQLite format 3\0', 'latin1');
// The write-ahead log and its shared-memory index beside a database file.
const SQLITE_SIDE_CARS = ['-wal', '-shm', '-journal'];

// A cell as JSON: a blob by its bytes in hexadecimal, the rest as stored.
function cell(value: unknown): Json {
  if (typeof value === 'bigint') return Number(value);
  if (value instanceof Uint8Array) return { blob: Buffer.from(value).toString('hex') };
  return value as Json;
}

// The schema and the rows of every table, each table's rows in sorted order,
// since their order in the file depends on when each was written and on
// identifiers the server made.
function readDatabase(path: string, normalize: Normalize): Record<string, Json> {
  const db = new Database(path);
  try {
    const schema = db.query('SELECT type, name, tbl_name AS "table", sql FROM sqlite_master').all() as Json[];
    const { user_version: userVersion } = db.query('PRAGMA user_version').get() as { user_version: number };
    const tables: Record<string, Json> = {};
    for (const row of schema as Array<Record<string, unknown>>) {
      if (row.type !== 'table') continue;
      const quoted = `"${String(row.name).replaceAll('"', '""')}"`;
      const rows = (db.query(`SELECT * FROM ${quoted}`).all() as unknown[])
        .map((cells) => JSON.stringify(normalize(Object.values(cells as object).map(cell))));
      tables[normalize(String(row.name)) as string] = rows.sort().map((cells) => JSON.parse(cells) as Json);
    }
    return { userVersion, schema: normalize(schema) as Json[], tables };
  } finally {
    db.close();
  }
}

// A text as JSON when it parses, and as its text otherwise.
function readText(text: string, normalize: Normalize): Record<string, Json> {
  try {
    return { kind: 'json', value: normalize(JSON.parse(text) as Json) };
  } catch {
    return { kind: 'text', value: normalize(text) };
  }
}

// A file that is not text compares by its digest.
function readBytes(bytes: Buffer, mode: string, normalize: Normalize): Json {
  try {
    return { mode, ...readText(new TextDecoder('utf-8', { fatal: true }).decode(bytes), normalize) };
  } catch {
    return { kind: 'binary', mode, sha256: createHash('sha256').update(bytes).digest('hex'), length: bytes.length };
  }
}

interface FileEntry {
  // Its path from the parity root, and the side-car suffixes beside it.
  path: string;
  target: string;
  mode: string;
  // Where a SQLite database is copied to before it is read.
  copy: string;
  sideCars: string[];
  normalize: Normalize;
}

// A SQLite database by its schema and rows, and any other file by its content.
async function readFileEntry({ path, target, mode, copy, sideCars, normalize }: FileEntry): Promise<Json> {
  const bytes = await readFile(target);
  if (!bytes.subarray(0, SQLITE_MAGIC.length).equals(SQLITE_MAGIC)) return readBytes(bytes, mode, normalize);
  // Read from a copy with its side-car files, so opening the database
  // checkpoints nothing: a restart finds the directory as the server left it.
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

// Every file and directory under config/ and workspace/, by path from the parity root.
export async function diskSnapshot(dirs: Pick<ParityDirectories, 'root' | 'configDir' | 'workspaceDir'>, normalize: Normalize): Promise<Json> {
  const entries = new Map<string, 'directory' | 'leaf'>();
  await entriesUnder(dirs.configDir, dirs.root, entries);
  await entriesUnder(dirs.workspaceDir, dirs.root, entries);
  const files: Record<string, Json> = {};
  const directories: Record<string, string> = {};
  const scratch = await mkdtemp(join(tmpdir(), 'garcon-parity-sqlite-'));
  try {
    for (const [index, path] of [...entries.keys()].sort().entries()) {
      const target = join(dirs.root, path);
      const info = await lstat(target);
      const name = normalize(path) as string;
      const mode = (info.mode & 0o777).toString(8).padStart(4, '0');
      if (info.isDirectory()) directories[name] = mode;
      else if (info.isSymbolicLink()) files[name] = { kind: 'symlink', target: normalize(await readlink(target)) };
      else if (info.isFile()) {
        files[name] = await readFileEntry({
          path, target, mode, copy: join(scratch, String(index)),
          sideCars: SQLITE_SIDE_CARS.filter((suffix) => entries.get(`${path}${suffix}`) === 'leaf'), normalize,
        });
      } else files[name] = { kind: 'other' };
    }
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
  return { directories, files };
}
