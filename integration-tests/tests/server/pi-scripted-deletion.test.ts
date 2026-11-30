import { chmod, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { describe, expect, test } from 'bun:test';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { waitForVisibleResponse } from '../../support/live-agent.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  piNativeSession,
  scriptedPiRunRequest,
  scriptedPiStartRequest,
  startScriptedPiTestEnvironment,
} from '../../support/scripted-pi.js';

const RETIREMENTS = 4;

describe.skipIf(process.platform === 'win32')('scripted Pi deletion', () => {
  for (const status of ['idle', 'active'] as const) {
    test(`repeatedly deleting ${status} chats exits their Pi processes and preserves the sibling`, async () => {
      const environment = startScriptedPiTestEnvironment();
      const binary = environment.serverEnvironment.GARCON_PI_BINARY!;
      let pidLog = '';
      try {
        await withIntegrationFixture(`pi-delete-${status}`, async (fixture) => {
          const siblingId = fixture.newChatId();
          const startAndSettle = async (chatId: string, reply: string) => {
            environment.model.scriptTurn([chatCompletionsText(reply)]);
            const cursor = fixture.client.markEvents();
            const turn = await fixture.client.startChat(scriptedPiStartRequest({
              chatId, projectPath: fixture.dirs.project, command: `produce ${reply}`,
            }));
            await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
          };
          await startAndSettle(siblingId, 'sibling reply');
          const siblingNative = await piNativeSession(fixture, siblingId);
          const peerProcesses = await recordedPids(pidLog);
          expect(peerProcesses).toHaveLength(1);
          const [siblingPid] = peerProcesses as [number];
          expect(processAlive(siblingPid)).toBe(true);

          for (let round = 1; round <= RETIREMENTS; round += 1) {
            const chatId = fixture.newChatId();
            await startAndSettle(chatId, `target reply ${round}`);
            const native = await piNativeSession(fixture, chatId);
            const nativeBefore = await readFile(native.path, 'utf8');
            const processes = await recordedPids(pidLog);
            expect(processes).toHaveLength(round + 1);
            const targetPid = processes.at(-1)!;
            expect(processes.filter(processAlive)).toEqual([siblingPid, targetPid]);

            const held = status === 'active'
              ? environment.model.scriptHeldTurn([chatCompletionsText(`retired reply ${round}`)])
              : null;
            let afterDelete: number;
            try {
              if (held) {
                await fixture.client.runChat(scriptedPiRunRequest({ chatId, command: 'hold until deleted' }));
                await held.requested;
              }
              expect(await fixture.client.deleteChat(chatId)).toEqual({ success: true });
              afterDelete = fixture.client.markEvents();
              await waitForProcessExit(targetPid);
            } finally {
              held?.release();
            }
            expect(processes.filter(processAlive)).toEqual([siblingPid]);
            expect((await fixture.client.listChats()).sessions.map(({ id }) => id)).toEqual([siblingId]);
            expect(await readFile(native.path, 'utf8')).toContain(nativeBefore);
            expect(await rejectionOf(fixture.client.reloadChat(chatId))).toMatchObject({
              response: { code: 'SESSION_NOT_FOUND' },
            });

            const reply = `sibling continuation ${round}`;
            environment.model.scriptTurn([chatCompletionsText(reply)]);
            const cursor = fixture.client.markEvents();
            const continuation = await fixture.client.runChat(scriptedPiRunRequest({
              chatId: siblingId, command: 'continue the surviving chat',
            }));
            await waitForVisibleResponse({
              fixture, chatId: siblingId, turnId: continuation.turnId,
              marker: reply, afterIndex: cursor,
            });
            expect(fixture.client.eventsSince(afterDelete).some((event) =>
              event.type === 'chat-messages' && event.chatId === chatId)).toBe(false);
            expect(await recordedPids(pidLog)).toEqual(processes);
            expect(processAlive(siblingPid)).toBe(true);
            environment.model.assertSettled();
          }
          expect(await piNativeSession(fixture, siblingId)).toEqual(siblingNative);
          await fixture.client.deleteChat(siblingId);
          await waitForProcessExit(siblingPid);
        }, {
          serverEnvironment: environment.serverEnvironment,
          async prepareWorkspace(directories) {
            await environment.prepareWorkspace(directories);
            pidLog = join(directories.root, 'pi-pids');
            const shim = join(directories.root, 'pi-record-pid');
            // Exec preserves the recorded PID and leaves Pi's real RPC transport untouched.
            await writeFile(shim, '#!/bin/sh\n'
              + 'if [ "$1" = "--mode" ] && [ "$2" = "rpc" ]; then\n'
              + '  printf "%s\\n" "$$" >> "$GARCON_TEST_PI_PID_LOG"\n'
              + 'fi\nexec "$GARCON_TEST_PI_BINARY" "$@"\n');
            await chmod(shim, 0o700);
            environment.serverEnvironment.GARCON_PI_BINARY = shim;
            environment.serverEnvironment.GARCON_TEST_PI_BINARY = binary;
            environment.serverEnvironment.GARCON_TEST_PI_PID_LOG = pidLog;
          },
        });
      } finally {
        environment.dispose();
      }
    }, 120_000);
  }
});

async function recordedPids(path: string): Promise<number[]> {
  return (await readFile(path, 'utf8')).trim().split('\n').map(Number);
}

function processAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ESRCH') return false;
    throw error;
  }
}

async function waitForProcessExit(pid: number): Promise<void> {
  const deadline = Date.now() + 10_000;
  while (processAlive(pid)) {
    if (Date.now() >= deadline) throw new Error(`Deleted chat left Pi process ${pid} running`);
    await Bun.sleep(20);
  }
}
