import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { ScheduledPromptStore } from '../../../../legacy/server/controller/scheduled-prompts/store.ts';
import type { ScheduledPrompt } from '../../../../../common/scheduled-prompts.ts';

const CLAIM_TIME = '2030-01-01T12:00:00.000Z';
const FILE = 'scheduled-prompts.json';

type Step =
  | { operation: 'claim'; id: string; at: string }
  | { operation: 'reconcile'; at: string; includeCurrentMinute?: boolean }
  | { operation: 'create' | 'replace'; prompt: ScheduledPrompt; revision: number }
  | { operation: 'restore'; prompt: ScheduledPrompt }
  | { operation: 'remove'; id: string; revision: number }
  | { operation: 'reorder'; ids: string[]; revision: number };

async function apply(store: ScheduledPromptStore, step: Step): Promise<unknown> {
  switch (step.operation) {
    case 'claim': return await store.claimOccurrence(step.id, step.at);
    case 'reconcile': return await store.reconcileMissed(new Date(step.at), step);
    case 'create': return (await store.create(step.prompt, step.revision), null);
    case 'replace': return await store.replace(step.prompt, step.revision);
    case 'remove': return await store.remove(step.id, step.revision);
    case 'restore': return (await store.restore(step.prompt), null);
    case 'reorder': return (await store.reorder(step.ids, step.revision), null);
  }
}

export async function runStoreScript(input: { seed?: unknown; steps?: Step[] }) {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'garcon-schedule-record-'));
  const originalDate = globalThis.Date;
  const filePath = path.join(dir, FILE);
  try {
    globalThis.Date = class extends originalDate {
      constructor(value?: string) { super(value === undefined ? CLAIM_TIME : value); }
    } as DateConstructor;
    const source = input.seed === undefined ? null : JSON.stringify(input.seed) + '\n';
    if (source !== null) await fs.writeFile(filePath, source);
    const store = new ScheduledPromptStore(dir);
    await store.init();
    const snapshot = () => ({ revision: store.revision, prompts: store.list() });
    const initial = snapshot();
    const steps = [];
    for (const step of input.steps ?? []) {
      try {
        steps.push({ value: await apply(store, step), snapshot: snapshot() });
      } catch (error) {
        const failure = error as Error & { code?: string; status?: number; retryable?: boolean };
        steps.push({ error: { code: failure.code, message: failure.message, status: failure.status, retryable: failure.retryable }, snapshot: snapshot() });
      }
    }
    const names = await fs.readdir(dir);
    const backups = await Promise.all(names.filter(name => name.startsWith(FILE + '.v')).map(name => fs.readFile(path.join(dir, name), 'utf8')));
    const disk = names.includes(FILE) ? await fs.readFile(filePath, 'utf8') : null;
    return { initial, steps, backups, disk };
  } finally {
    globalThis.Date = originalDate;
    await fs.rm(dir, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  const [dir, operation] = process.argv.slice(2);
  if (!dir) throw new Error('Expected the synthetic workspace path');
  const store = new ScheduledPromptStore(dir);
  await store.init();
  if (operation === 'reorder') {
    await store.reorder(store.list().map(prompt => prompt.id).reverse(), store.revision);
  }
  console.log(JSON.stringify({ revision: store.revision, prompts: store.list() }));
}
