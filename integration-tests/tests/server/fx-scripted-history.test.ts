import { afterEach, describe, expect, test } from 'bun:test';
import { assistantContents, userContents } from '../../support/chat-assertions.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import { FxAcpOwner } from '../../support/fx-acp-probe.js';
import { GarconWsRequestError } from '../../support/garcon-client.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { waitForVisibleResponse } from '../../support/live-agent.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  FX_BINARY,
  fxNativeSession,
  scriptedFxStartRequest,
  setupScriptedFx,
} from '../../support/scripted-fx.js';

const TURN_TIMEOUT_MS = 120_000;

async function withExternalOwner(
  fixture: IntegrationFixture,
  sessionId: string,
  modelBaseUrl: string,
  run: (owner: FxAcpOwner) => Promise<void>,
): Promise<void> {
  const { home, project } = fixture.executionDirs;
  const owner = await FxAcpOwner.start({
    binary: FX_BINARY, home, cwd: project, gatewayBaseUrl: `${modelBaseUrl}/unexpected-gateway`,
  });
  try {
    await owner.load(sessionId, project);
    await run(owner);
  } finally {
    await owner.close();
  }
}

describe.skipIf(!FX_BINARY)('scripted fx native history', () => {
  const startFx = setupScriptedFx(afterEach);

  test('busy Reload preserves the ledger and external owner, then succeeds after release', async () => {
    const testEnvironment = startFx();
    const prompt = `SCRIPTED_FX_BUSY_PROMPT_${crypto.randomUUID()}`;
    const reply = `SCRIPTED_FX_BUSY_REPLY_${crypto.randomUUID()}`;
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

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

      await withExternalOwner(fixture, session.agentSessionId, testEnvironment.model.baseUrl, async (owner) => {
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
      });
      await fixture.client.reloadChat(chatId);

      const reloaded = await fixture.client.getMessages(chatId);
      expect(reloaded.transcriptViewId).not.toBe(before.transcriptViewId);
      expect(userContents(reloaded.messages)).toEqual(userContents(before.messages));
      expect(assistantContents(reloaded.messages)).toEqual(assistantContents(before.messages));
      expect((await fxNativeSession(fixture, chatId)).agentSessionId).toBe(session.agentSessionId);
      expect(testEnvironment.model.requests()).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, testEnvironment.fixtureOptions);
  }, TURN_TIMEOUT_MS);

  test('Reload keeps every turn in order across the native 256-update page boundary', async () => {
    const testEnvironment = startFx();
    const turns = Array.from({ length: 129 }, (_, index) => ({
      prompt: `SCRIPTED_FX_PAGE_PROMPT_${index}`,
      reply: `SCRIPTED_FX_PAGE_REPLY_${index}`,
    }));
    for (const turn of turns) testEnvironment.model.scriptTurn([chatCompletionsText(turn.reply)]);

    await withIntegrationFixture('fx-scripted-history-pages', async (fixture) => {
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      const first = turns[0]!;
      const turn = await fixture.client.startChat(scriptedFxStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: first.prompt,
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: first.reply, afterIndex });
      const { agentSessionId } = await fxNativeSession(fixture, chatId);
      await fixture.restartGarcon();

      await withExternalOwner(fixture, agentSessionId, testEnvironment.model.baseUrl, async (owner) => {
        for (const { prompt } of turns.slice(1)) {
          const result = await owner.request('session/prompt', {
            sessionId: agentSessionId, prompt: [{ type: 'text', text: prompt }],
          });
          expect(result).toMatchObject({ stopReason: 'end_turn' });
        }
      });

      await fixture.client.reloadChat(chatId);
      let page = await fixture.client.getMessages(chatId);
      const messages = [...page.messages];
      while (page.nextBeforeOrdinal !== null) {
        page = await fixture.client.getMessages(chatId, {
          beforeOrdinal: page.nextBeforeOrdinal,
          transcriptViewId: page.transcriptViewId,
        });
        messages.unshift(...page.messages);
      }
      expect(userContents(messages)).toEqual(turns.map(({ prompt }) => prompt));
      expect(assistantContents(messages)).toEqual(turns.map(({ reply }) => reply));
      expect(testEnvironment.model.requests()).toHaveLength(turns.length);
      testEnvironment.model.assertSettled();
    }, testEnvironment.fixtureOptions);
  }, TURN_TIMEOUT_MS);
});
