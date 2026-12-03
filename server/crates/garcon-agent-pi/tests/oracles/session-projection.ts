import { mkdtempDisposable, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadPiChatMessages } from '../../../../legacy/server-agents/pi/src/agents/pi/history-loader.js';

const integrationTests = fileURLToPath(new URL('../../../../../integration-tests/', import.meta.url));
const { buildSessionProjection } = await import(Bun.resolveSync('@earendil-works/pi-coding-agent', integrationTests)) as typeof import('../../../../../integration-tests/node_modules/@earendil-works/pi-coding-agent');

// These are the specimens in integration-tests/tests/server/pi-session-projection.test.ts.
type Entry = Record<string, unknown>;
const at = '2026-01-01T00:00:00.000Z';
function entry(id: string, parentId: string | null | undefined, fields: Entry): Entry {
  return { id, parentId, timestamp: at, ...fields };
}
function message(id: string, parentId: string | null | undefined, role: string, content: unknown) {
  return entry(id, parentId, { type: 'message', message: { role, content, timestamp: Date.parse(at) } });
}
function edit(id: string, parentId: string, targetId: string, replacement: unknown) {
  return entry(id, parentId, { type: 'context_edit', targetId, replacement });
}

const base = [
  message('user', null, 'user', 'synthetic request'),
  message('answer', 'user', 'assistant', [{ type: 'text', text: 'synthetic answer' }]),
  message('tool', 'answer', 'toolResult', [{ type: 'text', text: 'synthetic result' }]),
  entry('custom', 'tool', { type: 'custom_message', customType: 'synthetic', content: 'synthetic custom', display: true }),
];
const uncheckedKeys = [
  { type: 'message', id: 1, parentId: null, message: { role: 'user', content: 'original' } },
  { type: 'message', id: true, parentId: 1, message: { role: 'assistant', content: [{ type: 'text', text: 'reply' }] } },
  { type: 'context_edit', id: 'edit', parentId: true, targetId: 1, replacement: { content: 'edited' } },
];
const samples: Array<[string, Entry[]]> = [
  ['empty', []],
  ['ordinary', base],
  ['malformed inactive branch', [entry('inactive', null, { type: 'message', message: null }), ...base]],
  ['sibling branches', [...base, message('sibling', 'user', 'assistant', []), message('leaf', 'custom', 'user', 'active')]],
  ['missing parent', [...base, message('orphan', 'missing', 'user', 'orphan')]],
  ['omitted parent', [...base, message('orphan', undefined, 'user', 'orphan')]],
  ['missing content', [message('user', null, 'user', null), message('answer', 'user', 'assistant', undefined)]],
  ['unchecked parent and edit keys', uncheckedKeys],
  ['timestamp coercion is limited to synthesized messages', [
    entry('meta', null, { type: 'usage', timestamp: { toString: null } }),
    entry('summary', 'meta', { type: 'branch_summary', summary: 'summary', timestamp: [at] }),
  ]],
  ['unchecked native values', [
    message('user', null, 'user', 'request'),
    edit('edit', 'user', 'user', 'incomplete'),
    entry('raw', 'edit', { type: 'message', message: 'unknown message' }),
    entry('checkpoint', 'raw', { type: 'compaction', firstKeptEntryId: 'user', summary: 'summary',
      tokensBefore: 1, systemMessage: 'unknown checkpoint', timestamp: Date.parse(at) }),
  ]],
  ['edits and omissions', [...base,
    edit('replace', 'custom', 'user', { content: 'edited' }),
    edit('replace-again', 'replace', 'user', { content: 'latest edit' }),
    edit('omit', 'replace-again', 'answer', null),
    edit('replace-tool', 'omit', 'tool', { content: 'tool edit' }),
    edit('replace-custom', 'replace-tool', 'custom', { content: 'custom edit' }),
    edit('sibling-edit', 'custom', 'user', { content: 'wrong branch' }),
    entry('leaf', 'replace-custom', { type: 'usage', kind: 'cache_warm' }),
  ]],
  ...['answer', 'missing', 'compacted'].map((firstKeptEntryId): [string, Entry[]] => [`compaction retaining ${firstKeptEntryId}`, [...base,
    entry('compacted', 'custom', { type: 'compaction', firstKeptEntryId, summary: 'synthetic summary', tokensBefore: 100 }),
    message('next', 'compacted', 'user', 'after compaction'),
  ]]),
  ['nested compaction and system checkpoint', [...base,
    entry('first', 'custom', { type: 'compaction', firstKeptEntryId: 'answer', summary: 'first', tokensBefore: 100 }),
    message('system', 'first', 'system', 'old system'),
    message('kept', 'system', 'assistant', []),
    edit('before', 'kept', 'kept', { content: 'edited retained answer' }),
    entry('second', 'before', { type: 'compaction', firstKeptEntryId: 'first', summary: 'second', tokensBefore: 200,
      systemMessage: { role: 'system', content: 'current system', timestamp: Date.parse(at) } }),
    edit('after', 'second', 'answer', { content: 'outside retained range' }),
    message('new-system', 'after', 'system', 'after compaction system'),
  ]],
];
function project(entries: Entry[]) {
  return buildSessionProjection(entries as Parameters<typeof buildSessionProjection>[0]).entries;
}

const malformed = [null, undefined].flatMap(container => ['kept', 'missing'].map((firstKeptEntryId) => {
  const entries = [
    entry('malformed', null, { type: 'message', message: container }),
    message('kept', 'malformed', 'user', 'synthetic retained request'),
    entry('compaction', 'kept', { type: 'compaction', firstKeptEntryId, summary: 'summary', tokensBefore: 100 }),
  ];
  let rejected = false;
  try { project(entries); } catch { rejected = true; }
  return { name: `${container} before compaction retaining ${firstKeptEntryId}`, entries, rejected };
}));

await using home = await mkdtempDisposable(join(tmpdir(), 'pi-history-oracle-'));
const file = join(home.path, 'session.jsonl');
await writeFile(file, uncheckedKeys.map(value => JSON.stringify(value)).join('\n'));
const messages = (await loadPiChatMessages(file)).map(({ type, content }) => ({ type, content }));
const result = {
  samples: samples.map(([name, entries]) => ({
    name, entries,
    projection: project(entries).map(({ sourceEntry, messages }) => ({ source: entries.indexOf(sourceEntry), messages })),
  })),
  history: { entries: uncheckedKeys, messages },
  malformed,
};
process.stdout.write(JSON.stringify(result, null, 2) + '\n');
