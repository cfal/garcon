import { expect } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { basename, dirname, join } from 'node:path';
import { garconCommandResultContent } from '../../contract/garcon-command-results.js';
import type { ChatMessagesMessage } from '../../contract/ws-events.js';
import { decodeStoredLedgerRow, ledgerRowsToTranscriptMessages } from './ledger-fixture.js';
import { userContents } from './chat-assertions.js';
import { withTimeout } from './deferred.js';
import { chatCompletionsText } from './fake-chat-completions-model.js';
import { setExecutorScriptRules } from './garcon-script.js';
import { withIntegrationFixture } from './integration-fixture.js';
import { readPublicationLedger } from './ledger-publication-witness.js';
import { startPiScheduleSettlementHold } from './pi-schedule-settlement-hold.js';
import { scheduledPromptRenameHold } from './scheduled-prompt-rename-hold.js';
import { scriptedPiStartRequest, startScriptedPiTestEnvironment } from './scripted-pi.js';

const command = '<garcon-schedule every="5m" busy="skip" />';
const answer = 'Synthetic result acknowledged.';

export async function witnessPiScheduleResult() {
  const order = process.env.GARCON_TEST_PI_SCHEDULE_ORDER ?? 'terminal-first';
  if (!['terminal-first', 'qualify-terminal-first', 'reject-notice-first'].includes(order)) {
    throw new Error(`Unknown Pi schedule witness order: ${order}`);
  }
  await runPiScheduleWitness(order);
}

export async function witnessPiResultBeforeSettlement() {
  await runPiScheduleWitness('notice-first');
}

async function runPiScheduleWitness(order: string) {
  const noticeFirst = order === 'notice-first';
  const reverse = order === 'reject-notice-first';
  const environment = startScriptedPiTestEnvironment();
  if (noticeFirst) {
    const { prepareWorkspace, serverEnvironment } = environment;
    environment.prepareWorkspace = async directories => {
      await prepareWorkspace(directories);
      const recorder = join(directories.home, 'record-pi-input');
      await writeFile(recorder, `#!/bin/bash
if [[ " $* " == *" --mode rpc "* ]]; then
  exec "$GARCON_TEST_PI_CLI" "$@" < <(tee -a "$HOME/pi-input.jsonl")
fi
exec "$GARCON_TEST_PI_CLI" "$@"
`, { mode: 0o700 });
      serverEnvironment.GARCON_TEST_PI_CLI = serverEnvironment.GARCON_PI_BINARY!;
      serverEnvironment.GARCON_PI_BINARY = recorder;
    };
  }
  const rename = reverse || noticeFirst ? undefined : scheduledPromptRenameHold();
  let settlement: Awaited<ReturnType<typeof startPiScheduleSettlementHold>> | undefined;
  try {
    if (order !== 'terminal-first') settlement = await startPiScheduleSettlementHold(environment);
    await withIntegrationFixture('pi-scripted-agent-commands', async fixture => {
      await setExecutorScriptRules(fixture, { schedule: 'allow', manage_schedules: 'deny' });
      const { client } = fixture;
      const source = fixture.newChatId();
      const target = join(fixture.dirs.workspace, 'scheduled-prompts.json');
      const expectedTarget = { type: 'existing-chat', chatId: source, busyBehavior: 'skip' } as const;
      const start = scriptedPiStartRequest({ chatId: source, projectPath: fixture.dirs.project, command: 'Issue the synthetic command.' });
      let delivered: string | undefined;
      environment.model.scriptTurn(() => {
        if (reverse) settlement!.holdControllerTraffic();
        return [chatCompletionsText(command)];
      });
      environment.model.scriptTurn(request => {
        expect(delivered).toBeUndefined();
        delivered = request.lastUserText;
        return [chatCompletionsText(answer)];
      });
      const cursor = client.markEvents();
      const piInputs = async () => {
        const lines = await Bun.file(join(fixture.executionDirs.home, 'pi-input.jsonl')).text();
        return lines.split('\n').slice(0, -1).map(line => JSON.parse(line).type as string)
          .filter(type => type === 'prompt' || type === 'steer');
      };
      const ledger = () => readPublicationLedger(fixture.dirs.workspace, source);
      const installed = () => Bun.file(target).json();
      const message = (predicate: (event: ChatMessagesMessage) => boolean, description: string, afterIndex = cursor) =>
        client.waitForEvent((event): event is ChatMessagesMessage =>
          event.type === 'chat-messages' && event.chatId === source && predicate(event),
        description, { afterIndex, timeoutMs: 15_000 });
      const notice = () => message(event => event.messages.some(({ message }) =>
        message.type === 'transcript-notice' && message.detail?.type === 'agent-schedule-outcome'), 'Pi schedule outcome');
      const waitForParkedSettlement = async () => {
        const frame = await withTimeout(settlement!.entered, 15_000, () => 'Pi did not emit the held agent_settled line');
        expect(JSON.parse(frame.toString()).type).toBe('agent_settled');
      };
      try {
        await rename?.arm();
        const active = await client.startChat(start);
        const terminal = () => message(event => event.turnId === active.turnId && event.firstOrdinal >= 4 && event.messages.length === 0,
          'original Pi terminal span');
        let candidateId: string | undefined;
        if (rename) {
          const candidate = await rename.pendingCandidate();
          const controllerPid = fixture.garcon.pid;
          if (controllerPid === null) throw new Error('Controller exited during the schedule rename hold');
          expect(candidate.pid).toBe(controllerPid);
          expect(candidate.target).toBe(target);
          expect(dirname(candidate.source)).toBe(fixture.dirs.workspace);
          expect(basename(candidate.source)).toMatch(new RegExp(`^\\.scheduled-prompts\\.json\\.${candidate.pid}\\.[0-9a-f-]+\\.tmp$`));
          const draft = await Bun.file(candidate.source).json();
          expect(draft.prompts).toHaveLength(1);
          expect(draft.prompts[0]).toMatchObject({ target: expectedTarget });
          candidateId = draft.prompts[0].id;
          expect(typeof candidateId).toBe('string');
          if (settlement) {
            await waitForParkedSettlement();
            expect(ledger().lastOrdinal).toBe(3);
            settlement.releaseSettlement();
          }
          const original = await terminal();
          const finished = await client.waitForTurnTerminal(source, active.turnId, { afterIndex: cursor, timeoutMs: 15_000 });
          expect(finished.type).toBe('agent-run-finished');
          expect(client.events().indexOf(original)).toBeLessThan(client.events().indexOf(finished));
          expect(ledger().rows.at(-1)).toMatchObject({ kind: 'run-ended', ordinal: 4 });
          expect(await Bun.file(target).exists()).toBe(false);
          await rename.release();
        } else {
          await waitForParkedSettlement();
          const created = await notice();
          expect(created.firstOrdinal).toBe(4);
          expect(ledger().lastOrdinal).toBe(4);
          expect(ledger().rows.at(-1)?.kind).toBe('notice');
          expect((await installed()).prompts).toHaveLength(1);
          expect(client.events().slice(cursor).some(event => event.type === 'agent-run-finished'
            && event.chatId === source && event.turnId === active.turnId)).toBe(false);
          if (noticeFirst) {
            const queued = `control input lane mutation chatId=${source} operation=enqueue`;
            const deadline = performance.now() + 15_000;
            while (!fixture.garcon.logs.some(line => line.includes(queued))) {
              if (performance.now() >= deadline) throw new Error(`Missing private Pi reply: ${queued}`);
              await Bun.sleep(10);
            }
            expect(await piInputs()).toEqual(['prompt']);
            expect(environment.model.requests()).toHaveLength(1);
          }
          settlement!.releaseSettlement();
          if (reverse) {
            await terminal();
            expect(ledger().rows.at(-1)).toMatchObject({ kind: 'run-ended', ordinal: 5 });
            settlement!.restoreControllerTraffic();
          }
        }

        const original = await terminal();
        const published = await notice();
        const outcomeRow = published.messages.find(({ message }) =>
          message.type === 'transcript-notice' && message.detail?.type === 'agent-schedule-outcome');
        const outcome = outcomeRow?.message.type === 'transcript-notice' ? outcomeRow.message.detail : null;
        if (!outcomeRow || outcome?.type !== 'agent-schedule-outcome' || outcome.status !== 'created') {
          throw new Error('Missing typed Pi schedule creation outcome');
        }
        const acknowledgment = await message(event => event.messages.some(({ message }) =>
          message.type === 'assistant-message' && message.content === answer), 'private action result acknowledged');
        const followUp = await message(event => event.turnId !== undefined && event.turnId !== active.turnId,
          'Pi private-result follow-up terminal row', client.events().indexOf(acknowledgment) + 1);
        expect(followUp.turnId).toBeDefined();
        await client.waitForTurnTerminal(source, followUp.turnId!, { afterIndex: cursor, timeoutMs: 15_000 });
        const transcript = await client.getMessages(source);
        const schedules = await client.getScheduledPrompts();

        const events = client.events().slice(cursor);
        const durable = ledger();
        const rows = durable.rows.map(decodeStoredLedgerRow);
        const frames = events.filter((event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === source);
        const finished = events.filter(event => (event.type === 'agent-run-finished' || event.type === 'agent-run-failed') && event.chatId === source);
        expect(finished).toMatchObject([
          { type: 'agent-run-finished', turnId: active.turnId, outcome: 'finished' },
          { type: 'agent-run-finished', turnId: followUp.turnId, outcome: 'finished' },
        ]);
        expect(events.indexOf(original)).toBeLessThan(events.indexOf(finished[0]!));
        expect(events.indexOf(followUp)).toBeLessThan(events.indexOf(finished[1]!));
        expect(outcome).toMatchObject({ requestViewId: durable.viewId, requestOrdinal: 3 });
        expect(transcript).toMatchObject({ chatId: source, transcriptViewId: durable.viewId, lastOrdinal: 7 });
        expect(transcript.messages.filter(({ message }) => message.type === 'transcript-notice'
          && message.detail?.type === 'agent-schedule-outcome')).toEqual([outcomeRow]);
        expect(userContents(transcript.messages)).toEqual([start.command]);
        expect(JSON.stringify(transcript.messages)).not.toContain('<garcon-schedule');
        const result = garconCommandResultContent(outcome);
        expect(delivered?.endsWith(result)).toBe(true);
        expect(delivered?.split(result)).toHaveLength(2);
        const schedule = {
          id: outcome.scheduleId, target: expectedTarget,
          schedule: { intervalMinutes: 5 }, prompt: '<garcon-schedule-action />',
        };
        if (candidateId !== undefined) expect(outcome.scheduleId).toBe(candidateId);
        expect(schedules.prompts).toMatchObject([schedule]);
        expect((await installed()).prompts).toMatchObject([schedule]);
        expect(rows.map(row => row.ordinal)).toEqual([1, 2, 3, 4, 5, 6, 7]);
        let frontier = 0;
        for (const frame of frames) {
          expect(frame.transcriptViewId).toBe(durable.viewId);
          expect(frame.firstOrdinal).toBe(frontier + 1);
          expect(frame.messages).toEqual(ledgerRowsToTranscriptMessages(rows.slice(frontier, frame.lastOrdinal)));
          frontier = frame.lastOrdinal;
        }
        expect(frontier).toBe(7);
        expect(acknowledgment.messages).toMatchObject([{ ordinal: 6 }]);
        expect([followUp.firstOrdinal, followUp.lastOrdinal, followUp.messages.length]).toEqual([7, 7, 0]);
        expect(rows.filter(row => row.kind === 'run-ended')).toMatchObject([
          { ordinal: original.lastOrdinal, outcome: 'finished' }, { ordinal: 7, outcome: 'finished' },
        ]);
        expect([original.lastOrdinal, outcomeRow.ordinal], 'original terminal / schedule outcome ordinals')
          .toEqual(noticeFirst ? [5, 4] : [4, 5]);
        if (noticeFirst) {
          expect(await piInputs()).toEqual(['prompt', 'prompt']);
          expect(environment.model.requests()).toHaveLength(2);
          expect(events.indexOf(acknowledgment)).toBeGreaterThan(events.indexOf(original));
        }
        environment.model.assertSettled();
      } finally {
        settlement?.releaseSettlement();
        settlement?.restoreControllerTraffic();
        await rename?.close();
      }
    }, {
      ...(settlement?.fixtureOptions ?? environment),
      ...rename?.fixtureOptions,
      ...(noticeFirst ? { controllerEnvironment: { GARCON_LOG_LEVEL: 'debug' } } : {}),
    });
  } finally {
    await rename?.close();
    await settlement?.close();
    environment.dispose();
  }
}
