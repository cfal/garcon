import { afterEach, describe, expect, it, mock } from 'bun:test';
import { promises as fs } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import {
  PREAMBLE_ID_LIFETIME_MAX_COUNT,
  PREAMBLE_MAX_COUNT,
  PREAMBLES_FILE_MAX_BYTES,
} from '../../../../../../common/preambles.js';
import { PreambleCatalogCommittedUnknownError, PreambleStore } from '../store.ts';

const createdDirectories = [];
const AT = '2026-09-03T10:00:00.000Z';
const ID_A = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const ID_B = '80becfa6-c9c7-4b31-9190-fd23c0bedf9c';
const ID_C = '936903ad-8b98-43eb-a7d4-c17ce0dc18d8';
const ID_D = 'c338bd5c-95ea-4bb9-97cb-f0122042497e';

async function temporaryDirectory() {
  const directory = path.join(os.tmpdir(), `garcon-preambles-${randomUUID()}`);
  await fs.mkdir(directory, { recursive: true });
  createdDirectories.push(directory);
  return directory;
}

function preamble(id, overrides = {}) {
  return {
    id,
    enabled: true,
    title: `Preamble ${id}`,
    content: `Body ${id}`,
    scope: { type: 'global' },
    agentIds: [],
    tagFilter: { mode: 'any', tags: [] },
    createdAt: AT,
    updatedAt: AT,
    ...overrides,
  };
}

function bundledPreamble(id, overrides = {}) {
  const { createdAt: _createdAt, updatedAt: _updatedAt, ...definition } = preamble(id, {
    enabled: false,
    ...overrides,
  });
  return definition;
}

afterEach(async () => {
  for (const directory of createdDirectories.splice(0)) {
    await fs.rm(directory, { recursive: true, force: true });
  }
});

async function writeCatalog(directory, file) {
  await fs.writeFile(path.join(directory, 'preambles.json'), JSON.stringify(file, null, 2));
}

async function readCatalog(directory) {
  return JSON.parse(await fs.readFile(path.join(directory, 'preambles.json'), 'utf8'));
}

describe('PreambleStore version two', () => {
  it('installs missing bundled preambles in one revision and makes restart reconciliation a no-op', async () => {
    const directory = await temporaryDirectory();
    const bundled = [bundledPreamble(ID_A), bundledPreamble(ID_B)];
    const store = new PreambleStore(directory);
    await store.init();

    expect(await store.installBundledPreambles(bundled, new Date(AT))).toEqual({
      installed: 2,
      deferred: 0,
    });
    expect(store.snapshot()).toEqual({
      revision: 1,
      preambles: [preamble(ID_A, { enabled: false }), preamble(ID_B, { enabled: false })],
    });
    const firstFile = await fs.readFile(path.join(directory, 'preambles.json'), 'utf8');

    const reopened = new PreambleStore(directory);
    await reopened.init();
    expect(await reopened.installBundledPreambles(bundled, new Date('2026-09-16T00:00:00.000Z')))
      .toEqual({ installed: 0, deferred: 0 });
    expect(await fs.readFile(path.join(directory, 'preambles.json'), 'utf8')).toBe(firstFile);
    expect(reopened.snapshot()).toEqual(store.snapshot());
  });

  it('preserves active bundled edits and retired bundled IDs while appending new entries', async () => {
    const directory = await temporaryDirectory();
    const edited = preamble(ID_A, { enabled: true, title: 'Customized instructions' });
    await writeCatalog(directory, {
      version: 2,
      revision: 7,
      preambles: [edited],
      retiredPreambleIds: [ID_B],
    });
    const store = new PreambleStore(directory);
    await store.init();

    expect(await store.installBundledPreambles([
      bundledPreamble(ID_A),
      bundledPreamble(ID_B),
      bundledPreamble(ID_C),
    ], new Date(AT))).toEqual({ installed: 1, deferred: 0 });
    expect(store.snapshot()).toEqual({
      revision: 8,
      preambles: [edited, preamble(ID_C, { enabled: false })],
    });
    expect(await readCatalog(directory)).toMatchObject({
      revision: 8,
      retiredPreambleIds: [ID_B],
    });
  });

  it('defers bundled entries in source order when the active catalog is full', async () => {
    const directory = await temporaryDirectory();
    const active = Array.from({ length: PREAMBLE_MAX_COUNT - 1 }, (_, index) => preamble(
      `00000000-0000-4000-8000-${String(index).padStart(12, '0')}`,
    ));
    await writeCatalog(directory, {
      version: 2,
      revision: 4,
      preambles: active,
      retiredPreambleIds: [],
    });
    const store = new PreambleStore(directory);
    await store.init();

    expect(await store.installBundledPreambles([
      bundledPreamble(ID_C),
      bundledPreamble(ID_D),
    ], new Date(AT))).toEqual({ installed: 1, deferred: 1 });
    expect(store.snapshot()).toMatchObject({
      revision: 5,
      preambles: [...active, preamble(ID_C, { enabled: false })],
    });
  });

  it('rejects duplicate or malformed bundled definitions before writing', async () => {
    const directory = await temporaryDirectory();
    const store = new PreambleStore(directory);
    await store.init();

    await expect(store.installBundledPreambles([
      bundledPreamble(ID_A),
      bundledPreamble(ID_A),
    ], new Date(AT))).rejects.toThrow('duplicate IDs');
    await expect(store.installBundledPreambles([
      bundledPreamble('not-a-uuid'),
    ], new Date(AT))).rejects.toMatchObject({ code: 'PREAMBLE_VALIDATION_FAILED' });
    expect(store.snapshot()).toEqual({ revision: 0, preambles: [] });
    await expect(fs.access(path.join(directory, 'preambles.json'))).rejects.toMatchObject({
      code: 'ENOENT',
    });
  });

  it('migrates a valid version-one catalog at initialization', async () => {
    const directory = await temporaryDirectory();
    const { agentIds: _agentIds, tagFilter: _tagFilter, ...legacyPreamble } = preamble(ID_A);
    await writeCatalog(directory, {
      version: 1,
      revision: 7,
      preambles: [legacyPreamble],
    });

    const store = new PreambleStore(directory);
    await store.init();

    expect(await readCatalog(directory)).toEqual({
      version: 2,
      revision: 7,
      preambles: [preamble(ID_A)],
      retiredPreambleIds: [],
    });
    const reopened = new PreambleStore(directory);
    await reopened.init();
    expect(reopened.snapshot()).toEqual(store.snapshot());
  });

  it('normalizes legacy version-two filters in memory and persists them on mutation', async () => {
    const directory = await temporaryDirectory();
    const { agentIds: _agentIds, tagFilter: _tagFilter, ...legacyPreamble } = preamble(ID_A);
    const legacyFile = {
      version: 2,
      revision: 7,
      preambles: [legacyPreamble],
      retiredPreambleIds: [],
    };
    await writeCatalog(directory, legacyFile);

    const store = new PreambleStore(directory);
    await store.init();

    expect(store.snapshot().preambles).toEqual([preamble(ID_A)]);
    expect(await readCatalog(directory)).toEqual(legacyFile);

    await store.reorder([ID_A], 7);
    expect(await readCatalog(directory)).toEqual({
      version: 2,
      revision: 8,
      preambles: [preamble(ID_A)],
      retiredPreambleIds: [],
    });
  });

  it('fails visibly on an invalid legacy ID instead of rewriting it', async () => {
    const directory = await temporaryDirectory();
    await writeCatalog(directory, {
      version: 1,
      revision: 1,
      preambles: [preamble('legacy-id')],
    });
    await expect(new PreambleStore(directory).init()).rejects.toThrow();
    expect(await readCatalog(directory)).toMatchObject({ version: 1 });
  });

  it('moves a deleted ID into tombstones atomically and preserves it across restart', async () => {
    const directory = await temporaryDirectory();
    const store = new PreambleStore(directory);
    await store.init();
    await store.create(preamble(ID_A), 0);
    await store.create(preamble(ID_B), 1);

    await store.remove(ID_A, 2);

    expect(store.snapshot().preambles.map((entry) => entry.id)).toEqual([ID_B]);
    expect(await readCatalog(directory)).toMatchObject({
      version: 2,
      revision: 3,
      retiredPreambleIds: [ID_A],
    });

    const reopened = new PreambleStore(directory);
    await reopened.init();
    expect(reopened.snapshot().preambles.map((entry) => entry.id)).toEqual([ID_B]);

    // A later catalog creation can never acquire the retired identity.
    await expect(reopened.create(preamble(ID_A), 3)).rejects.toMatchObject({
      code: 'PREAMBLE_ID_COLLISION',
    });
    await reopened.create(preamble(ID_C), 3);
    expect((await readCatalog(directory)).preambles.map((entry) => entry.id))
      .toEqual([ID_B, ID_C]);
    expect(await readCatalog(directory)).toMatchObject({
      retiredPreambleIds: [ID_A],
    });
  });

  it('persists unique snippet aliases and removes an alias on update', async () => {
    const directory = await temporaryDirectory();
    const store = new PreambleStore(directory);
    await store.init();
    await store.create(preamble(ID_A, { snippetShortName: 'review' }), 0);

    await expect(store.create(
      preamble(ID_B, { snippetShortName: 'review' }),
      1,
    )).rejects.toMatchObject({ code: 'PREAMBLE_SNIPPET_NAME_CONFLICT' });
    expect(store.snapshot().revision).toBe(1);

    const { id: _id, createdAt: _createdAt, updatedAt: _updatedAt, ...definition } = preamble(ID_A);
    await store.update(ID_A, definition, '2026-09-04T10:00:00.000Z', 1);
    expect(store.snapshot().preambles[0]).not.toHaveProperty('snippetShortName');

    await store.create(preamble(ID_B, { snippetShortName: 'review' }), 2);
    expect((await readCatalog(directory)).preambles[1].snippetShortName).toBe('review');
  });

  it('rejects persisted duplicate, malformed, or overlapping tombstones', async () => {
    const cases = [
      { preambles: [], retiredPreambleIds: [ID_A, ID_A] },
      { preambles: [], retiredPreambleIds: [ID_A, 'not-a-uuid'] },
      { preambles: [preamble(ID_A)], retiredPreambleIds: [ID_A] },
    ];
    for (const file of cases) {
      const directory = await temporaryDirectory();
      await writeCatalog(directory, { version: 2, revision: 1, ...file });
      await expect(new PreambleStore(directory).init()).rejects.toThrow();
    }
  });

  it('rejects persisted duplicate snippet aliases', async () => {
    const directory = await temporaryDirectory();
    await writeCatalog(directory, {
      version: 2,
      revision: 1,
      preambles: [
        preamble(ID_A, { snippetShortName: 'review' }),
        preamble(ID_B, { snippetShortName: 'review' }),
      ],
      retiredPreambleIds: [],
    });

    await expect(new PreambleStore(directory).init()).rejects.toThrow(
      'duplicate snippet short names',
    );
  });

  it('rejects generated collisions against active and retired IDs without looping', async () => {
    const directory = await temporaryDirectory();
    const store = new PreambleStore(directory);
    await store.init();
    await store.create(preamble(ID_A), 0);
    await store.create(preamble(ID_B), 1);
    await store.remove(ID_B, 2);

    await expect(store.create(preamble(ID_A), 3)).rejects.toMatchObject({
      code: 'PREAMBLE_ID_COLLISION',
    });
    await expect(store.create(preamble(ID_B), 3)).rejects.toMatchObject({
      code: 'PREAMBLE_ID_COLLISION',
    });
    expect(store.snapshot()).toMatchObject({ revision: 3 });
  });

  it('rejects malformed records at the public store creation boundary', async () => {
    const directory = await temporaryDirectory();
    const store = new PreambleStore(directory);
    await store.init();

    await expect(store.create(preamble('not-a-uuid'), 0)).rejects.toMatchObject({
      code: 'PREAMBLE_VALIDATION_FAILED',
    });
    await expect(store.create(preamble(ID_A, { content: '   ' }), 0)).rejects.toMatchObject({
      code: 'PREAMBLE_VALIDATION_FAILED',
    });

    expect(store.snapshot()).toEqual({ revision: 0, preambles: [] });
  });

  it('requires generated builders to preserve the assigned canonical ID', async () => {
    const directory = await temporaryDirectory();
    const store = new PreambleStore(directory);
    await store.init();

    await expect(store.createWithGeneratedId(
      0,
      () => ID_A,
      () => preamble(ID_B),
    )).rejects.toMatchObject({ code: 'PREAMBLE_VALIDATION_FAILED' });
    await expect(store.createWithGeneratedId(
      0,
      () => ID_A,
      () => preamble('malformed'),
    )).rejects.toMatchObject({ code: 'PREAMBLE_VALIDATION_FAILED' });

    expect(store.snapshot()).toEqual({ revision: 0, preambles: [] });
  });

  it('enforces the lifetime ID ceiling without pruning tombstones', async () => {
    const directory = await temporaryDirectory();
    const store = new PreambleStore(directory);
    await store.init();
    // Fill the lifetime set to the ceiling through a persisted file.
    const retired = [];
    const active = [];
    for (let index = 0; index < PREAMBLE_ID_LIFETIME_MAX_COUNT; index += 1) {
      const id = `00000000-0000-4000-8000-${String(index).padStart(12, '0')}`;
      if (active.length < 1) active.push(preamble(id));
      else retired.push(id);
    }
    await writeCatalog(directory, {
      version: 2,
      revision: 1,
      preambles: active,
      retiredPreambleIds: retired,
    });
    const full = new PreambleStore(directory);
    await full.init();
    expect(full.lifetimeIdCount()).toBe(PREAMBLE_ID_LIFETIME_MAX_COUNT);
    await expect(full.create(preamble(ID_C), 1)).rejects.toMatchObject({
      code: 'PREAMBLE_ID_LIFETIME_LIMIT_REACHED',
    });
    // Deletion still retires an active entry at the ceiling.
    await full.remove(active[0].id, 1);
    expect(await readCatalog(directory)).toMatchObject({
      retiredPreambleIds: [...retired, active[0].id],
      preambles: active.slice(1).map((entry) => entry.id),
    });
  });

  it('accounts for the exact written payload including the trailing newline and incremented revision', async () => {
    // A legal catalog cannot reach the 64 MiB ceiling (lifetime and content
    // bounds cap it far below), so exact accounting is proven on the largest
    // legal shape: the on-disk byte length must equal the store's serialized
    // form with the incremented revision and trailing newline included.
    // Stay within the 64,000-code-unit combined composition budget: scope
    // each entry to a distinct exact path so no matching set combines them.
    const directory = await temporaryDirectory();
    const canonicalProjectBase = await fs.realpath(
      process.env.GARCON_PROJECT_BASE_DIR ?? os.homedir(),
    );
    const definitions = [];
    for (let index = 0; index < 3; index += 1) {
      definitions.push(preamble(`00000000-0000-4000-8000-${String(index).padStart(12, '0')}`, {
        content: 'C'.repeat(30_000),
        scope: {
          type: 'project-paths',
          rules: [{
            projectPath: path.join(
              canonicalProjectBase,
              `.garcon-preamble-size-${path.basename(directory)}-${index}`,
            ),
            includeNested: false,
          }],
        },
      }));
    }
    const store = new PreambleStore(directory);
    await store.init();
    let revision = 0;
    for (const definition of definitions) {
      await store.create(definition, revision);
      revision += 1;
    }
    const expectedPayload = `${JSON.stringify({
      version: 2,
      revision,
      preambles: definitions,
      retiredPreambleIds: [],
    }, null, 2)}\n`;
    const onDisk = await fs.readFile(path.join(directory, 'preambles.json'));
    expect(onDisk.byteLength).toBe(new TextEncoder().encode(expectedPayload).byteLength);
    expect(onDisk.byteLength).toBeGreaterThan(90_000);
    const reopened = new PreambleStore(directory);
    await reopened.init();
    expect(reopened.snapshot().preambles).toHaveLength(definitions.length);
  });

  it('fails closed when the persisted file exceeds the byte bound', async () => {
    const directory = await temporaryDirectory();
    await fs.writeFile(
      path.join(directory, 'preambles.json'),
      `${JSON.stringify({ version: 2, revision: 0, preambles: [], retiredPreambleIds: [] })}\n${'x'.repeat(PREAMBLES_FILE_MAX_BYTES)}`,
    );
    await expect(new PreambleStore(directory).init()).rejects.toThrow('maximum file size');
  });

  it('installs the candidate and fences mutations after a post-rename failure', async () => {
    const directory = await temporaryDirectory();
    const store = new PreambleStore(directory);
    await store.init();
    await store.create(preamble(ID_A), 0);

    // The temp-file write uses flag 'w'; the durability sync opens the
    // directory with flag 'r'. Failing only the latter simulates a post-rename
    // durability failure.
    const originalOpen = fs.open;
    fs.open = async (target, flags, ...rest) => {
      if (flags === 'r' && typeof target === 'string' && target === directory) {
        throw new Error('injected directory sync failure');
      }
      return originalOpen(target, flags, ...rest);
    };
    try {
      await expect(store.remove(ID_A, 1)).rejects.toBeInstanceOf(PreambleCatalogCommittedUnknownError);
    } finally {
      fs.open = originalOpen;
    }

    // The renamed candidate is authoritative: the tombstone is installed.
    expect(store.snapshot().preambles).toEqual([]);
    expect(await readCatalog(directory)).toMatchObject({
      retiredPreambleIds: [ID_A],
    });
    // Later mutations stay fenced until an explicit sync retry or restart.
    await expect(store.create(preamble(ID_C), 2)).rejects.toMatchObject({
      code: 'PREAMBLE_CATALOG_SAVE_UNKNOWN',
    });
    // Reads remain available from the installed snapshot.
    expect(store.snapshot().revision).toBe(2);
    // Restart reloads the file and clears the fence; the tombstone survives.
    const reopened = new PreambleStore(directory);
    await reopened.init();
    expect(reopened.snapshot().preambles).toEqual([]);
    await reopened.create(preamble(ID_C), 2);
    expect(reopened.snapshot().preambles.map((entry) => entry.id)).toEqual([ID_C]);
  });

  it('keeps the old snapshot authoritative on a pre-rename failure', async () => {
    const directory = await temporaryDirectory();
    const store = new PreambleStore(directory);
    await store.init();
    await store.create(preamble(ID_A), 0);
    const before = store.snapshot();

    const originalRename = fs.rename;
    fs.rename = async () => {
      throw new Error('injected rename failure');
    };
    try {
      await expect(store.remove(ID_A, 1)).rejects.toThrow('injected rename failure');
    } finally {
      fs.rename = originalRename;
    }

    expect(store.snapshot()).toEqual(before);
    expect(await readCatalog(directory)).toMatchObject({ revision: 1 });
  });
});
