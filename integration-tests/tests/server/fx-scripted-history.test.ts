import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { assistantContents, userContents } from '../../support/chat-assertions.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import { FxAcpOwner } from '../../support/fx-acp-probe.js';
import { GarconWsRequestError } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { waitForVisibleResponse } from '../../support/live-agent.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  FX_BINARY,
  fxNativeSession,
  scriptedFxStartRequest,
  startScriptedFxTestEnvironment,
  type ScriptedFxTestEnvironment,
} from '../../support/scripted-fx.js';

const TURN_TIMEOUT_MS = 120_000;

let environment: ScriptedFxTestEnvironment | undefined;

describe.skipIf(!FX_BINARY)('scripted fx native history', () => {
  beforeEach(() => {
    environment = startScriptedFxTestEnvironment();
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test('busy Reload preserves the ledger and external owner, then succeeds after release', async () => {
    if (!environment) throw new Error('Scripted fx environment was not started.');
    const testEnvironment = environment;
    const prompt = `SCRIPTED_FX_BUSY_PROMPT_${crypto.randomUUID()}`;
    const reply = `SCRIPTED_FX_BUSY_REPLY_${crypto.randomUUID()}`;
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);
    let owner: FxAcpOwner | undefined;

    try {
      await withIntegrationFixture('fx-scripted-history-busy', async (fixture) => {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const turn = await fixture.client.startChat(scriptedFxStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: prompt,
        }));
        await waitForVisibleResponse({
          fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor,
        });
        const session = await fxNativeSession(fixture, chatId);
        const before = await fixture.client.getMessages(chatId);
        await fixture.restartGarcon();

        owner = await FxAcpOwner.start({
          binary: FX_BINARY,
          home: fixture.executionDirs.home,
          cwd: fixture.executionDirs.project,
          gatewayBaseUrl: `${testEnvironment.model.baseUrl}/unexpected-gateway`,
        });
        await owner.load(session.agentSessionId, fixture.executionDirs.project);
        const ownerPid = owner.pid;

        const failure = await rejectionOf(fixture.client.reloadChat(chatId));
        expect(failure).toBeInstanceOf(GarconWsRequestError);
        expect(failure).toMatchObject({ response: {
          code: 'HISTORY_LOAD_FAILED',
          message: expect.stringContaining('another fx process'),
          retryable: true,
        } });
        expect(owner.exited).toBe(false);
        expect(owner.pid).toBe(ownerPid);
        expect(await fixture.client.getMessages(chatId)).toEqual(before);

        await owner.close();
        owner = undefined;
        await fixture.client.reloadChat(chatId);

        const reloaded = await fixture.client.getMessages(chatId);
        expect(reloaded.transcriptViewId).not.toBe(before.transcriptViewId);
        expect(userContents(reloaded.messages)).toEqual(userContents(before.messages));
        expect(assistantContents(reloaded.messages)).toEqual(assistantContents(before.messages));
        expect((await fxNativeSession(fixture, chatId)).agentSessionId).toBe(session.agentSessionId);
        expect(testEnvironment.model.requests()).toHaveLength(1);
        testEnvironment.model.assertSettled();
      }, testEnvironment.fixtureOptions);
    } finally {
      await owner?.close();
    }
  }, TURN_TIMEOUT_MS);
});
