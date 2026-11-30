import { Database } from 'bun:sqlite';
import { expect, test } from 'bun:test';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { assistantContents } from '../../support/chat-assertions.js';
import { chatCompletionsText, chatCompletionsToolUse } from '../../support/fake-chat-completions-model.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { expectFinished, LIVE_TURN_TIMEOUT_MS } from '../../support/live-agent.js';
import { scriptedPiRunRequest, scriptedPiStartRequest, startScriptedPiTestEnvironment } from '../../support/scripted-pi.js';

const FIRST_INPUT = 'Synthetic initial Pi ledger input';
const RESUME_INPUT = 'Synthetic resumed Pi ledger input';
const STEER_INPUT = 'Synthetic Pi ledger steer';
const SQL = `
  SELECT r.ordinal, r.kind, r.client_message_id AS clientMessageId, r.payload_json AS payloadJson
  FROM transcript_rows AS r JOIN transcript_views AS v ON r.view_id = v.view_id
  WHERE v.status = 'current' ORDER BY r.ordinal
`;

interface StoredRow {
  ordinal: number;
  kind: string;
  clientMessageId: string | null;
  payloadJson: string;
}

interface Observation {
  event: 'session_start' | 'input';
  input: string | null;
  pid: number;
  rows: StoredRow[];
}

function ledgerPath(fixture: IntegrationFixture, chatId: string): string {
  return join(fixture.dirs.workspace, 'transcript-ledgers', chatId, 'ledger.sqlite');
}

function readRows(fixture: IntegrationFixture, chatId: string): StoredRow[] {
  const database = new Database(ledgerPath(fixture, chatId), { readonly: true });
  try {
    return database.query<StoredRow, []>(SQL).all();
  } finally {
    database.close();
  }
}

function value(row: StoredRow): Record<string, unknown> {
  return (JSON.parse(row.payloadJson) as { value: Record<string, unknown> }).value;
}

async function observations(fixture: IntegrationFixture): Promise<Observation[]> {
  return (await readFile(join(fixture.dirs.project, 'pi-ledger-observations.jsonl'), 'utf8'))
    .trim().split('\n').map(line => JSON.parse(line) as Observation);
}

function assertCommittedInput(rows: StoredRow[], clientMessageId: string, content: string, steer: boolean): void {
  const admitted = rows.filter(row => row.clientMessageId === clientMessageId);
  expect(admitted).toHaveLength(1);
  expect(admitted[0]!.kind).toBe('user-input');
  expect(value(admitted[0]!)).toMatchObject({
    clientMessageId, steer, message: { type: 'user-message', content },
  });
}

function startLedgerProbe() {
  return startScriptedPiTestEnvironment({ extensionSource: `
import { appendFileSync, existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
export default function (pi) {
  function observe(event, input, cwd) {
    const address = join(cwd, 'pi-ledger-address');
    if (!existsSync(address)) return;
    const database = new DatabaseSync(readFileSync(address, 'utf8'), { readOnly: true });
    try {
      const rows = database.prepare(${JSON.stringify(SQL)}).all();
      appendFileSync(join(cwd, 'pi-ledger-observations.jsonl'), JSON.stringify({ event, input, rows, pid: process.pid }) + '\\n');
    } finally { database.close(); }
  }
  pi.on('session_start', (_event, ctx) => {
    if (existsSync(join(ctx.cwd, 'pi-reject-start'))) process.exit(42);
    observe('session_start', null, ctx.cwd);
  });
  pi.on('input', (event, ctx) => {
    if (event.source !== 'rpc') return;
    observe('input', event.text, ctx.cwd);
    if (event.text === ${JSON.stringify(STEER_INPUT)}) return { action: 'handled' };
  });
}
` });
}

test('commits input before Pi starts and stores session and provider events in order', async () => {
  const environment = startLedgerProbe();
  try {
    environment.model.scriptTurn([chatCompletionsToolUse('cts_tool', 'bash', { command: 'printf %s synthetic-cts-tool' })]);
    environment.model.scriptTurn([chatCompletionsText('Synthetic first reply')]);
    environment.model.scriptTurn([chatCompletionsText('Synthetic resumed reply')]);
    await withIntegrationFixture('pi-ledger-start', async (fixture) => {
      const chatId = fixture.newChatId();
      await writeFile(join(fixture.dirs.project, 'pi-ledger-address'), ledgerPath(fixture, chatId));

      const start = scriptedPiStartRequest({ chatId, projectPath: fixture.dirs.project, command: FIRST_INPUT });
      const firstCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(start);
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, first.turnId!, {
        afterIndex: firstCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);
      const atStart = (await observations(fixture)).find(({ event }) => event === 'session_start');
      expect(atStart).toBeDefined();
      assertCommittedInput(atStart!.rows, start.clientMessageId, FIRST_INPUT, false);

      const firstRows = readRows(fixture, chatId);
      const sessionRows = firstRows.filter(row => row.kind === 'session');
      expect(sessionRows).toHaveLength(1);
      const providerRows = firstRows.filter(row => row.kind === 'provider-row');
      expect(providerRows.map(row => value(row).type)).toEqual(['bash-tool-use', 'tool-result', 'assistant-message']);
      expect(value(providerRows[0]!)).toMatchObject({ command: 'printf %s synthetic-cts-tool' });
      expect(value(providerRows[1]!)).toMatchObject({ toolId: value(providerRows[0]!).toolId, isError: false });
      expect(value(providerRows[2]!)).toMatchObject({ content: 'Synthetic first reply' });
      expect(sessionRows[0]!.ordinal).toBeLessThan(providerRows[0]!.ordinal);
      expect(firstRows.at(-1)?.kind).toBe('run-ended');

      const resume = scriptedPiRunRequest({ chatId, command: RESUME_INPUT });
      const secondCursor = fixture.client.markEvents();
      const second = await fixture.client.runChat(resume);
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, second.turnId!, {
        afterIndex: secondCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);
      const atResume = (await observations(fixture)).find(({ input }) => input === RESUME_INPUT);
      expect(atResume).toBeDefined();
      assertCommittedInput(atResume!.rows, resume.clientMessageId, RESUME_INPUT, false);
      const final = readRows(fixture, chatId);
      expect(final.slice(0, firstRows.length)).toEqual(firstRows);
      expect(final.filter(row => row.kind === 'session')).toEqual(sessionRows);
      expect(final.slice(firstRows.length).map(row => row.kind)).toEqual(['user-input', 'provider-row', 'run-ended']);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
  } finally { environment.dispose(); }
}, 120_000);

test('commits exact steer input before the real Pi input hook', async () => {
  const environment = startLedgerProbe();
  const held = environment.model.scriptHeldTurn([chatCompletionsText('Synthetic held reply')]);
  try {
    await withIntegrationFixture('pi-ledger-steer', async (fixture) => {
      const chatId = fixture.newChatId();
      await writeFile(join(fixture.dirs.project, 'pi-ledger-address'), ledgerPath(fixture, chatId));
      const cursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(scriptedPiStartRequest({ chatId, projectPath: fixture.dirs.project, command: FIRST_INPUT }));
      await held.requested;
      const clientMessageId = crypto.randomUUID();
      try {
        expect(await fixture.client.steer({ chatId, clientMessageId, clientRequestId: crypto.randomUUID(), content: STEER_INPUT }))
          .toMatchObject({ status: 'accepted', turnId: first.turnId });
        const seen = (await observations(fixture)).filter(({ input }) => input === STEER_INPUT);
        expect(seen).toHaveLength(1);
        assertCommittedInput(seen[0]!.rows, clientMessageId, STEER_INPUT, true);
        expect(seen[0]!.rows.some(row => row.kind === 'run-ended')).toBe(false);
      } finally { held.release(); }
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, first.turnId!, {
        afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
  } finally { environment.dispose(); }
}, 120_000);

test('records one core interruption before a held Pi turn can finish', async () => {
  const environment = startScriptedPiTestEnvironment();
  const held = environment.model.scriptHeldTurn([chatCompletionsText('Synthetic output that must not be delivered')]);
  try {
    await withIntegrationFixture('pi-ledger-stop', async (fixture) => {
      const chatId = fixture.newChatId();
      await fixture.client.startChat(scriptedPiStartRequest({ chatId, projectPath: fixture.dirs.project, command: FIRST_INPUT }));
      await held.requested;
      const cursor = fixture.client.markEvents();
      try {
        const stopped = await fixture.client.stopChat({ chatId, clientRequestId: crypto.randomUUID() });
        expect(stopped.outcome).toBe('interrupt-requested');
        await fixture.client.waitForProcessing(chatId, false, { afterIndex: cursor });
        const rows = readRows(fixture, chatId);
        const terminals = rows.filter(row => row.kind === 'run-ended');
        expect(terminals).toHaveLength(1);
        expect(value(terminals[0]!)).toMatchObject({ outcome: 'interrupted', origin: 'core' });
        expect(terminals[0]!.ordinal).toBe(rows.at(-1)!.ordinal);
        expect(rows.some(row => row.kind === 'provider-row')).toBe(false);
        const idleStop = await fixture.client.stopChat({ chatId, clientRequestId: crypto.randomUUID() });
        expect(idleStop.outcome).toBe('already-idle');
        expect(readRows(fixture, chatId)).toEqual(rows);
      } finally { held.release(); }
    }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
  } finally { environment.dispose(); }
}, 120_000);

test('keeps an established Pi source after a fresh start fails', async () => {
  const environment = startLedgerProbe();
  const held = environment.model.scriptHeldTurn([chatCompletionsText('Synthetic surviving reply')]);
  try {
    environment.model.scriptTurn([chatCompletionsText('Synthetic reply on the reused source')]);
    await withIntegrationFixture('pi-ledger-failed-start', async (fixture) => {
      const established = fixture.newChatId();
      const rejected = fixture.newChatId();
      const rejectedProject = join(fixture.dirs.project, 'new-source');
      await mkdir(rejectedProject);
      await writeFile(join(rejectedProject, 'pi-reject-start'), 'reject startup');
      await writeFile(join(fixture.dirs.project, 'pi-ledger-address'), ledgerPath(fixture, established));
      const cursor = fixture.client.markEvents();
      const initial = await fixture.client.startChat(scriptedPiStartRequest({
        chatId: established, projectPath: fixture.dirs.project, command: FIRST_INPUT,
      }));
      await held.requested;
      const before = readRows(fixture, established);
      const firstInput = (await observations(fixture)).find(({ input }) => input === FIRST_INPUT);
      expect(firstInput).toBeDefined();
      try {
        const start = scriptedPiStartRequest({
          chatId: rejected, projectPath: rejectedProject, command: 'Synthetic input to the rejected source',
        });
        await expect(fixture.client.startChat(start)).rejects.toMatchObject({ status: 500 });
        const failure = await fixture.client.waitForTurnTerminal(rejected, undefined, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });
        expect(failure).toMatchObject({
          type: 'agent-run-failed', clientRequestId: start.clientRequestId, error: 'Pi process exited with code 42',
        });
        expect(readRows(fixture, established)).toEqual(before);
      } finally { held.release(); }
      expectFinished((await fixture.client.waitForTurnTerminal(established, initial.turnId!, {
        afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);
      const resume = await fixture.client.runChat(scriptedPiRunRequest({ chatId: established, command: RESUME_INPUT }));
      expectFinished((await fixture.client.waitForTurnTerminal(established, resume.turnId!, {
        afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);
      const resumedInput = (await observations(fixture)).find(({ input }) => input === RESUME_INPUT);
      expect(resumedInput?.pid).toBe(firstInput!.pid);
      expect(assistantContents((await fixture.client.getMessages(established)).messages))
        .toEqual(['Synthetic surviving reply', 'Synthetic reply on the reused source']);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
  } finally { environment.dispose(); }
}, 120_000);
