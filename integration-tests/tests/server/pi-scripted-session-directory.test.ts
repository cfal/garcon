import { rm, writeFile } from 'node:fs/promises';
import { join, sep } from 'node:path';
import { expect, test } from 'bun:test';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { waitForVisibleResponse } from '../../support/live-agent.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  piNativeSession, scriptedPiStartRequest, startScriptedPiTestEnvironment,
} from '../../support/scripted-pi.js';

test('does not bind a Pi session until its directory can be created', async () => {
  const environment = startScriptedPiTestEnvironment();
  let blocker = '';
  try {
    await withIntegrationFixture('pi-scripted-session-directory', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const failure = await rejectionOf(fixture.client.startChat(scriptedPiStartRequest({
        chatId, projectPath: fixture.dirs.project, command: 'synthetic first prompt',
      }), 'refusedPiSessionDirectory'));
      expect(failure).toMatchObject({ status: 500 });
      expect(fixture.client.eventsSince(cursor).some(event =>
        event.type === 'chat-session-created' && event.chatId === chatId,
      )).toBe(false);
      expect(environment.model.requestsSince(0)).toEqual([]);

      await rm(blocker);
      const reply = 'synthetic reply after repairing session storage';
      environment.model.scriptTurn([chatCompletionsText(reply)]);
      const retryCursor = fixture.client.markEvents();
      const retry = await fixture.client.startChat(scriptedPiStartRequest({
        chatId, projectPath: fixture.dirs.project, command: 'synthetic retry prompt',
      }));
      await waitForVisibleResponse({
        fixture, chatId, turnId: retry.turnId, marker: reply, afterIndex: retryCursor,
      });
      expect((await piNativeSession(fixture, chatId)).path).toStartWith(join(blocker, 'sessions') + sep);
      environment.model.assertSettled();
    }, {
      serverEnvironment: environment.serverEnvironment,
      async prepareWorkspace(directories) {
        await environment.prepareWorkspace(directories);
        blocker = join(directories.home, 'session-blocker');
        await writeFile(blocker, 'synthetic blocker');
        environment.serverEnvironment.PI_CODING_AGENT_SESSION_DIR = join(blocker, 'sessions');
      },
    });
  } finally {
    environment.dispose();
  }
}, 120_000);
