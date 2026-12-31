import { Database } from 'bun:sqlite';
import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { existsSync } from 'node:fs';
import type {
  ChatPreambleSelectionTargetResponse,
  UpdateChatPreambleSelectionResponse,
} from '../../../contract/chat-preamble-selection-contracts.js';
import type {
  AgentHandoffCommandRequest,
  AgentRunCommandRequest,
} from '../../../contract/chat-command-contracts.js';
import { renderPreamblePrefix } from '../../support/preamble-prefix.js';
import type {
  PreambleDefinitionInput,
  PreamblesMutationResponse,
  PreamblesSnapshot,
} from '../../../contract/preambles.js';
import { assistantContents, userContents } from '../../support/chat-assertions.js';
import { expectedCarriedInput } from '../../support/carried-context.js';
import { claudeModelInputText, claudeText } from '../../support/fake-claude-model.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import { codexAssistantMessage } from '../../support/fake-codex-model.js';
import { forkAfterSourceSettles } from '../../support/fork-test-support.js';
import { GarconApiError, type ChatMessagesPage } from '../../support/garcon-client.js';
import {
  type IntegrationFixture,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import {
  reloadUntilNativeContains,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import {
  liveClaudeRunRequest,
  liveClaudeStartRequest,
} from '../../support/live-claude.js';
import { OpenCodeTransportController } from '../../support/opencode-transport-controller.js';
import {
  startScriptedClaudeTestEnvironment,
  type ScriptedClaudeTestEnvironment,
} from '../../support/scripted-claude.js';
import {
  startScriptedCodexTestEnvironment,
  type ScriptedCodexTestEnvironment,
} from '../../support/scripted-codex.js';
import {
  openCodeNativeSession,
  readOpenCodeSessionCount,
  readOpenCodeSessionRows,
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const PREAMBLE_BODY = 'SYNTHETIC_SCRIPTED_PROVIDER_PREAMBLE_BODY';
const PREAMBLE_BODY_TEMPLATE = `${PREAMBLE_BODY} for {{chat_id}}; literal \\{{chat_id}}`;
const PREAMBLE_TITLE = 'Scripted provider instructions';

describe('scripted provider preamble boundaries', () => {
  let claudeEnvironment: ScriptedClaudeTestEnvironment | undefined;
  let codexEnvironment: ScriptedCodexTestEnvironment | undefined;

  beforeAll(async () => {
    claudeEnvironment = await startScriptedClaudeTestEnvironment();
    try {
      codexEnvironment = await startScriptedCodexTestEnvironment();
    } catch (error) {
      claudeEnvironment.dispose();
      claudeEnvironment = undefined;
      throw error;
    }
  });

  afterAll(async () => {
    const errors: unknown[] = [];
    try {
      claudeEnvironment?.dispose();
    } catch (error) {
      errors.push(error);
    }
    try {
      await codexEnvironment?.dispose();
    } catch (error) {
      errors.push(error);
    }
    if (errors.length > 0) {
      throw new AggregateError(errors, 'Scripted preamble environment cleanup failed.');
    }
  });

  test('delivers and reconstructs preambles across native boundaries', async () => {
    if (!claudeEnvironment || !codexEnvironment) {
      throw new Error('Scripted provider environments were not initialized.');
    }
    const claude = claudeEnvironment;
    const codex = codexEnvironment;

    await withIntegrationFixture('preambles-scripted-boundaries', async (fixture) => {
      await createGlobalPreamble(fixture);

      const sourceChatId = fixture.newChatId();
      const initialPrompt = 'scripted new chat prompt';
      const initialReply = 'scripted new chat reply';
      claude.model.scriptTurn([claudeText(initialReply)]);
      const initialRequestIndex = claude.model.requests().length;
      const initialCursor = fixture.client.markEvents();
      const initial = await fixture.client.startChat(liveClaudeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: initialPrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: sourceChatId,
        turnId: initial.turnId,
        marker: initialReply,
        afterIndex: initialCursor,
      });
      expectPrefixedPrompt(
        claude.model.requests()[initialRequestIndex]?.lastUserText,
        initialPrompt,
        sourceChatId,
      );

      await reloadUntilNativeContains(fixture, sourceChatId, initialReply);
      const initialHistory = await fixture.client.getMessages(sourceChatId);
      expectApplicationImmediatelyBefore(initialHistory, initialPrompt);
      expect(applicationTitles(initialHistory)).toEqual([[PREAMBLE_TITLE]]);
      expect(JSON.stringify(initialHistory)).not.toContain(PREAMBLE_BODY);

      const forkChatId = fixture.newChatId();
      await forkAfterSourceSettles(fixture, sourceChatId, forkChatId);
      expect(applicationTitles(await fixture.client.getMessages(forkChatId))).toEqual([
        [PREAMBLE_TITLE],
      ]);

      const forkPrompt = 'scripted fork prompt';
      const forkReply = 'scripted fork reply';
      claude.model.scriptTurn([claudeText(forkReply)]);
      const forkRequestIndex = claude.model.requests().length;
      const forkCursor = fixture.client.markEvents();
      const fork = await fixture.client.runChat(liveClaudeRunRequest({
        chatId: forkChatId,
        command: forkPrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: forkChatId,
        turnId: fork.turnId,
        marker: forkReply,
        afterIndex: forkCursor,
      });
      expectPrefixedPrompt(
        claude.model.requests()[forkRequestIndex]?.lastUserText,
        forkPrompt,
        forkChatId,
      );
      const forkHistory = await fixture.client.getMessages(forkChatId);
      expect(applicationTitles(forkHistory)).toEqual([
        [PREAMBLE_TITLE],
        [PREAMBLE_TITLE],
      ]);
      expectApplicationImmediatelyBefore(forkHistory, forkPrompt);

      await reloadUntilNativeContains(fixture, forkChatId, forkReply);
      const reloadedForkHistory = await fixture.client.getMessages(forkChatId);
      expect(applicationTitles(reloadedForkHistory)).toEqual([
        [PREAMBLE_TITLE],
        [PREAMBLE_TITLE],
      ]);
      expectApplicationImmediatelyBefore(reloadedForkHistory, forkPrompt);
      expect(JSON.stringify(reloadedForkHistory)).not.toContain(PREAMBLE_BODY);

      const continuationChatId = fixture.newChatId();
      const continuationPrompt = 'scripted continuation prompt';
      const continuationReply = 'scripted continuation reply';
      claude.model.scriptTurn([claudeText(continuationReply)]);
      const continuationRequestIndex = claude.model.requests().length;
      const continuationCursor = fixture.client.markEvents();
      const continuation = await fixture.client.post<{ turnId?: string }>(
        '/api/v1/chats/handoff-run',
        {
          clientRequestId: crypto.randomUUID(),
          clientMessageId: crypto.randomUUID(),
          sourceChatId,
          chatId: continuationChatId,
          command: continuationPrompt,
        },
      );
      await waitForVisibleResponse({
        fixture,
        chatId: continuationChatId,
        turnId: continuation.turnId,
        marker: continuationReply,
        afterIndex: continuationCursor,
      });
      expectPrefixedPrompt(
        claude.model.requests()[continuationRequestIndex]?.lastUserText,
        continuationPrompt,
        continuationChatId,
      );
      const continuationHistory = await fixture.client.getMessages(continuationChatId);
      expect(applicationTitles(continuationHistory)).toEqual([
        [PREAMBLE_TITLE],
        [PREAMBLE_TITLE],
      ]);
      expectApplicationImmediatelyBefore(continuationHistory, continuationPrompt);

      const source = (await fixture.client.listChats()).sessions.find(
        (chat) => chat.id === sourceChatId,
      );
      if (!source) throw new Error('Scripted source chat disappeared before agent switch.');
      const codexAgent = (await fixture.client.listAgentCatalog()).agents.find(
        (agent) => agent.id === 'codex',
      );
      if (!codexAgent) throw new Error('Codex integration is unavailable.');

      const switchPrompt = 'scripted agent switch prompt';
      const switchReply = 'scripted agent switch reply';
      codex.model.scriptTurn([codexAssistantMessage(switchReply)]);
      const switchRequestIndex = codex.model.requests().length;
      const switchCursor = fixture.client.markEvents();
      const switchRequest = {
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        chatId: sourceChatId,
        command: switchPrompt,
        handoff: {
          expectedAgentOwnershipEpoch: source.agentOwnershipEpoch,
          target: {
            agentId: codexAgent.id,
            model: codexAgent.defaultModel,
            permissionMode: 'bypassPermissions',
            thinkingMode: 'low',
            agentSettings: codexAgent.defaultSettings,
          },
        },
      } satisfies Omit<AgentRunCommandRequest, 'transcriptViewId'>;
      const switched = await fixture.client.runChat(switchRequest);
      await waitForVisibleResponse({
        fixture,
        chatId: sourceChatId,
        turnId: switched.turnId,
        marker: switchReply,
        afterIndex: switchCursor,
      });
      expectPrefixedPrompt(
        codex.model.requests()[switchRequestIndex]?.lastUserText,
        switchPrompt,
        sourceChatId,
      );

      const switchedHistory = await fixture.client.getMessages(sourceChatId);
      expect(applicationTitles(switchedHistory)).toEqual([
        [PREAMBLE_TITLE],
        [PREAMBLE_TITLE],
      ]);
      expectApplicationImmediatelyBefore(switchedHistory, switchPrompt);
      expect(JSON.stringify(switchedHistory)).not.toContain(PREAMBLE_BODY);

      await reloadUntilNativeContains(fixture, sourceChatId, switchReply);
      const reloadedHistory = await fixture.client.getMessages(sourceChatId);
      expect(applicationTitles(reloadedHistory)).toEqual([
        [PREAMBLE_TITLE],
        [PREAMBLE_TITLE],
      ]);
      expectApplicationImmediatelyBefore(reloadedHistory, switchPrompt);
      expect(JSON.stringify(reloadedHistory)).not.toContain(PREAMBLE_BODY);

      claude.model.assertSettled();
      codex.model.assertSettled();
    }, {
      serverEnvironment: {
        ...claude.serverEnvironment,
        ...codex.serverEnvironment,
      },
      prepareWorkspace: codex.prepareWorkspace,
    });
  }, 180_000);

  test('adds preambles to human steers and preserves them through reload and fork', async () => {
    if (!claudeEnvironment) throw new Error('Scripted Claude environment was not initialized.');
    const { model, serverEnvironment } = claudeEnvironment;
    await withIntegrationFixture('insert-preambles-scripted-steers', async (fixture) => {
      const firstTitle = 'First inserted preamble';
      const secondTitle = 'Second inserted preamble';
      const firstBody = 'SYNTHETIC_FIRST_INSERTED_PREAMBLE';
      const secondBody = 'SYNTHETIC_SECOND_INSERTED_PREAMBLE';
      const thirdTitle = 'Queued inserted preamble';
      const thirdBody = 'SYNTHETIC_QUEUED_INSERTED_PREAMBLE';
      const firstId = await createGlobalPreamble(fixture, {
        enabled: false, title: firstTitle, content: firstBody, scope: { type: 'global' },
      });
      const secondId = await createGlobalPreamble(fixture, {
        enabled: false, title: secondTitle, content: secondBody, scope: { type: 'global' },
      });
      const thirdId = await createGlobalPreamble(fixture, {
        enabled: false, title: thirdTitle, content: thirdBody, scope: { type: 'global' },
      });
      const chatId = fixture.newChatId();
      const initialPrompt = 'Initial prompt before inserted preambles';
      const firstSteer = 'First human steer with inserted preamble';
      const secondSteer = 'Second human steer with inserted preamble';
      const reply = 'Reply after inserted preamble steers';
      const held = model.scriptHeldTurn([claudeText('Initial reply')]);
      model.scriptTurn([claudeText(reply)]);
      const requestCursor = model.markRequests();
      const eventCursor = fixture.client.markEvents();
      const started = await fixture.client.startChat({
        ...liveClaudeStartRequest({
          chatId,
          projectPath: fixture.dirs.project,
          command: initialPrompt,
          permissionMode: 'bypassPermissions',
        }),
        orderedPreambleIds: [],
      });
      if (!started.turnId) throw new Error('Missing active turn for inserted preamble steers.');
      await held.requested;
      const request = (content: string, id: string) => ({
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        chatId,
        content,
        addPreambleIds: [id],
      });
      const firstRequest = request(firstSteer, firstId);
      const secondRequest = request(secondSteer, secondId);
      const first = await fixture.client.steer(firstRequest);
      const second = await fixture.client.steer(secondRequest);
      expect(first).toMatchObject({ status: 'accepted', turnId: started.turnId });
      expect(second).toMatchObject({ status: 'accepted', turnId: started.turnId });
      expect(await fixture.client.steer(firstRequest)).toMatchObject({
        status: 'duplicate', turnId: started.turnId,
      });
      expect(await rejectionOf(fixture.client.steer(request('Steer with an unknown preamble', '3502b645-222b-49d2-ac39-1c91f9fb1176')))).toMatchObject({ status: 422, body: { errorCode: 'PREAMBLE_SELECTION_COMPOSITION_INVALID' } });
      expect(await rejectionOf(fixture.client.steer(request('/help', thirdId)))).toMatchObject({ status: 422, body: { errorCode: 'PREAMBLE_SLASH_COMMAND_BLOCKED' } });
      const target = await fixture.client.get<ChatPreambleSelectionTargetResponse>(
        `/api/v1/chats/preambles?chatId=${chatId}`,
      );
      expect(target.selection.orderedPreambleIds).toEqual([firstId, secondId, thirdId]);
      const admitted = await fixture.client.getMessages(chatId);
      expect(userContents(admitted.messages)).toEqual([initialPrompt, firstSteer, secondSteer]);
      expectApplicationImmediatelyBefore(admitted, firstSteer, [firstTitle]);
      expectApplicationImmediatelyBefore(admitted, secondSteer, [firstTitle, secondTitle]);
      expect(JSON.stringify(admitted.messages)).not.toContain(firstBody);
      expect(JSON.stringify(admitted.messages)).not.toContain(secondBody);

      held.release();
      const terminal = await fixture.client.waitForTurnTerminal(chatId, started.turnId, {
        afterIndex: eventCursor,
      });
      expect(terminal.type).toBe('agent-run-finished');
      const requests = model.requestsSince(requestCursor);
      const steeredText = claudeModelInputText(requests.at(-1)!);
      expect(steeredText).toContain(firstBody);
      expect(steeredText).toContain(secondBody);
      expect(steeredText.indexOf(firstBody)).toBeLessThan(steeredText.indexOf(firstSteer));
      expect(steeredText.indexOf(secondBody)).toBeLessThan(steeredText.indexOf(secondSteer));

      const nextPrompt = 'Queued input after the refused steer';
      const nextReply = 'Queued reply with the refused steer preamble';
      const nextCursor = fixture.client.markEvents();
      model.scriptTurn([claudeText(nextReply)]);
      await fixture.client.enqueue({
        chatId,
        content: nextPrompt,
        clientRequestId: crypto.randomUUID(),
        addPreambleIds: [thirdId],
      });
      const nextTerminal = await fixture.client.waitForTurnTerminal(chatId, undefined, {
        afterIndex: nextCursor,
      });
      await waitForVisibleResponse({
        fixture, chatId, turnId: nextTerminal.turnId, marker: nextReply, afterIndex: nextCursor,
      });
      const nextRequest = model.requests().at(-1);
      if (!nextRequest) throw new Error('Missing queued model request after the refused steer.');
      expect(nextRequest.lastUserText).toContain(thirdBody);
      expect(nextRequest.lastUserText.indexOf(thirdBody)).toBeLessThan(
        nextRequest.lastUserText.indexOf(nextPrompt),
      );
      expect((await fixture.client.get<ChatPreambleSelectionTargetResponse>(
        `/api/v1/chats/preambles?chatId=${chatId}`,
      )).selection).toEqual(target.selection);
      const afterQueue = await fixture.client.getMessages(chatId);
      expectApplicationImmediatelyBefore(afterQueue, nextPrompt, [firstTitle, secondTitle, thirdTitle]);
      expect(userContents(afterQueue.messages)).not.toContain('/help');

      await reloadUntilNativeContains(fixture, chatId, nextReply);
      const reloaded = await fixture.client.getMessages(chatId);
      expect(applicationTitles(reloaded)).toEqual([
        [firstTitle], [firstTitle, secondTitle], [firstTitle, secondTitle, thirdTitle],
      ]);
      expectApplicationImmediatelyBefore(reloaded, nextPrompt, [firstTitle, secondTitle, thirdTitle]);
      expect(JSON.stringify(reloaded.messages)).not.toContain(firstBody);
      expect(JSON.stringify(reloaded.messages)).not.toContain(secondBody);

      const forkChatId = fixture.newChatId();
      await forkAfterSourceSettles(fixture, chatId, forkChatId);
      const forked = await fixture.client.getMessages(forkChatId);
      expect(applicationTitles(forked)).toEqual([
        [firstTitle], [firstTitle, secondTitle], [firstTitle, secondTitle, thirdTitle],
      ]);
      expect(userContents(forked.messages)).toContain(nextPrompt);
      expect(JSON.stringify(forked.messages)).not.toContain(firstBody);
      expect(JSON.stringify(forked.messages)).not.toContain(secondBody);
      model.assertSettled();
    }, { serverEnvironment });
  }, 180_000);
});

describe.skipIf(process.platform !== 'linux')('OpenCode scripted provider preamble boundaries', () => {
  test('[TLV5-PREAMBLE.03-OPENCODE-SCRIPTED-01] applies ordered OpenCode preambles once after a blocked boundary input', async () => {
    await withOpenCodePreambleFixture(async (fixture, { model }) => {
      const defaultId = await createGlobalPreamble(fixture);
      const manualTitle = 'Manual OpenCode instructions';
      const manualBody = 'SYNTHETIC_MANUAL_OPENCODE_BODY';
      const manualId = await createGlobalPreamble(fixture, {
        enabled: false,
        title: manualTitle,
        content: `${manualBody} for {{chat_id}}`,
        scope: { type: 'global' },
      });
      const chatId = fixture.newChatId();
      const slash = '/help';
      const start = scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: slash,
      });
      const blocked = { status: 422, body: { errorCode: 'PREAMBLE_SLASH_COMMAND_BLOCKED' } };
      expect(await rejectionOf(fixture.client.startChat(start))).toMatchObject(blocked);
      const empty = await fixture.client.getMessages(chatId);
      expect(userContents(empty.messages)).toEqual([]);
      expect(applicationTitles(empty)).toEqual([]);
      expect(model.requests()).toHaveLength(0);

      const run = async (command: string, reply: string) => {
        const index = model.requests().length;
        model.scriptTurn([chatCompletionsText(reply)]);
        const cursor = fixture.client.markEvents();
        const turn = await fixture.client.runChat(scriptedOpenCodeRunRequest({ chatId, command }));
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
        const request = model.requests()[index];
        if (!request) throw new Error(`No OpenCode model request for ${command}.`);
        return request.lastUserText;
      };
      const first = 'OpenCode initial preamble input';
      const firstText = await run(first, 'OpenCode initial preamble reply');
      expectPrefixedPrompt(firstText, first, chatId);
      expect(firstText).not.toContain(manualBody);

      const target = await fixture.client.get<ChatPreambleSelectionTargetResponse>(
        `/api/v1/chats/preambles?chatId=${chatId}`,
      );
      expect(target.selection.orderedPreambleIds).toEqual([defaultId]);
      const saved = await fixture.client.put<UpdateChatPreambleSelectionResponse>('/api/v1/chats/preambles', {
        chatId,
        transcriptViewId: target.transcriptViewId,
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        expectedRevision: target.selection.revision,
        orderedPreambleIds: [manualId, defaultId],
      });
      expect(saved.projection.eligiblePreambles).toEqual([
        { id: manualId, title: manualTitle }, { id: defaultId, title: PREAMBLE_TITLE },
      ]);
      const beforeBlocked = await fixture.client.getMessages(chatId);
      expect(await rejectionOf(fixture.client.runChat(scriptedOpenCodeRunRequest({ chatId, command: slash }))))
        .toMatchObject(blocked);
      expect((await fixture.client.getMessages(chatId)).messages).toEqual(beforeBlocked.messages);
      expect(model.requests()).toHaveLength(1);

      const currentTitle = 'Updated manual OpenCode instructions';
      const currentBody = 'SYNTHETIC_UPDATED_OPENCODE_BODY';
      const catalog = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
      await fixture.client.put<PreamblesMutationResponse>('/api/v1/preambles', {
        expectedRevision: catalog.revision,
        id: manualId,
        preamble: {
          enabled: false,
          title: currentTitle,
          content: `${currentBody} for {{chat_id}}`,
          scope: { type: 'global' },
        },
      });
      const selected = 'OpenCode selection boundary input';
      const selectedText = await run(selected, 'OpenCode selection boundary reply');
      expectPrefixedPrompt(selectedText, selected, chatId);
      expect(selectedText).not.toContain(manualBody);
      expect(selectedText).toContain(`${currentBody} for ${chatId}`);
      expect(selectedText.indexOf(currentBody)).toBeLessThan(selectedText.indexOf(PREAMBLE_BODY));
      const ordinary = 'OpenCode ordinary input after selection';
      expect(await run(ordinary, 'OpenCode ordinary reply')).toBe(ordinary);
      const history = await fixture.client.getMessages(chatId);
      expect(userContents(history.messages)).toEqual([first, selected, ordinary]);
      expect(applicationTitles(history)).toEqual([[PREAMBLE_TITLE], [currentTitle, PREAMBLE_TITLE]]);
      expectApplicationImmediatelyBefore(history, first);
      expectApplicationImmediatelyBefore(history, selected, [currentTitle, PREAMBLE_TITLE]);
      expect(JSON.stringify(history)).not.toContain(PREAMBLE_BODY);
      expect(JSON.stringify(history)).not.toContain(manualBody);
      expect(JSON.stringify(history)).not.toContain(currentBody);
    });
  }, 120_000);

  test('[TLV5-PREAMBLE.04-OPENCODE-SCRIPTED-01] reconstructs preamble receipts from real OpenCode history on reload and fork', async () => {
    await withOpenCodePreambleFixture(async (fixture, { model }) => {
      await createGlobalPreamble(fixture);
      const chatId = fixture.newChatId();
      const first = 'OpenCode visible source input';
      const reply = 'OpenCode visible source reply';
      model.scriptTurn([chatCompletionsText(reply)]);
      const cursor = fixture.client.markEvents();
      const start = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: first,
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: start.turnId, marker: reply, afterIndex: cursor });
      const source = await openCodeNativeSession(fixture, chatId);
      const sourcePrompt = model.requests()[0]?.lastUserText;
      expectPrefixedPrompt(sourcePrompt, first, chatId);
      expect(readOpenCodeSessionRows(source).parts.map(({ data }) => data.text)).toContain(sourcePrompt);

      const receipts = (target: string) => probeTranscriptLedger(transcriptLedgerPath(fixture.dirs.workspace, target))
        .filter(({ kind }) => kind === 'user-input')
        .map(({ value }) => ({ boundary: value.preambleBoundary, receipt: value.preamblePrefixReceipt }));
      const initialReceipts = receipts(chatId);
      expect(initialReceipts).toEqual([{
        boundary: expect.any(Object),
        receipt: expect.objectContaining({ format: 'preamble-v1', sha256: expect.stringMatching(/^[0-9a-f]{64}$/) }),
      }]);

      const assertHistory = async (target: string, prompts: string[]) => {
        const history = await fixture.client.getMessages(target);
        expect(userContents(history.messages)).toEqual(prompts);
        expect(applicationTitles(history)).toEqual(prompts.map(() => [PREAMBLE_TITLE]));
        for (const prompt of prompts) expectApplicationImmediatelyBefore(history, prompt);
        expect(JSON.stringify(history)).not.toContain(PREAMBLE_BODY);
        return history.transcriptViewId;
      };
      const sourceView = await assertHistory(chatId, [first]);
      await reloadUntilNativeContains(fixture, chatId, reply);
      expect(await assertHistory(chatId, [first])).not.toBe(sourceView);
      expect(receipts(chatId)).toEqual(initialReceipts);

      const forkId = fixture.newChatId();
      await forkAfterSourceSettles(fixture, chatId, forkId);
      const fork = await openCodeNativeSession(fixture, forkId);
      expect(fork.agentSessionId).not.toBe(source.agentSessionId);
      expect(readOpenCodeSessionRows(fork).parts.map(({ data }) => data.text)).toContain(sourcePrompt);
      await assertHistory(forkId, [first]);
      expect(receipts(forkId)).toEqual(initialReceipts);

      const second = 'OpenCode visible fork input';
      const forkReply = 'OpenCode visible fork reply';
      model.scriptTurn([chatCompletionsText(forkReply)]);
      const forkCursor = fixture.client.markEvents();
      const resumed = await fixture.client.runChat(scriptedOpenCodeRunRequest({ chatId: forkId, command: second }));
      await waitForVisibleResponse({ fixture, chatId: forkId, turnId: resumed.turnId, marker: forkReply, afterIndex: forkCursor });
      expectPrefixedPrompt(model.requests()[1]?.lastUserText, second, forkId);
      const forkView = await assertHistory(forkId, [first, second]);
      const forkReceipts = receipts(forkId);
      expect(forkReceipts).toHaveLength(2);
      expect(forkReceipts[1]?.receipt).not.toEqual(initialReceipts[0]?.receipt);
      await reloadUntilNativeContains(fixture, forkId, forkReply);
      expect(await assertHistory(forkId, [first, second])).not.toBe(forkView);
      expect(receipts(forkId)).toEqual(forkReceipts);
      await assertHistory(chatId, [first]);
    });
  }, 120_000);

  test('[TLV5-PREAMBLE.04-OPENCODE-SCRIPTED-02] [TLV5-ADOPT.08-OPENCODE-SCRIPTED-02] refuses a native OpenCode fork without the completed preamble occurrence, then reconstructs it on retry', async () => {
    await withOpenCodePreambleFixture(async (fixture, { model }) => {
      await createGlobalPreamble(fixture);
      const { client } = fixture;
      const sourceChatId = fixture.newChatId();
      const command = 'Synthetic completed input with a preamble receipt';
      const reply = 'Synthetic completed reply to the preamble input';
      model.scriptTurn([chatCompletionsText(reply)]);
      const cursor = client.markEvents();
      const start = await client.startChat(scriptedOpenCodeStartRequest({
        chatId: sourceChatId, projectPath: fixture.dirs.project, command,
      }));
      await waitForVisibleResponse({ fixture, chatId: sourceChatId, turnId: start.turnId, marker: reply, afterIndex: cursor });
      const native = await openCodeNativeSession(fixture, sourceChatId);
      const providerInput = model.requests()[0]?.lastUserText;
      if (!providerInput) throw new Error('The pinned model did not receive the source input.');
      expectPrefixedPrompt(providerInput, command, sourceChatId);
      expect(readOpenCodeSessionRows(native).parts.map(({ data }) => data.text)).toContain(providerInput);
      const sourceLedger = transcriptLedgerPath(fixture.dirs.workspace, sourceChatId);
      const sourceRows = probeTranscriptLedger(sourceLedger);
      const sourceInput = sourceRows.find(({ kind }) => kind === 'user-input');
      expect(sourceInput?.value.preamblePrefixReceipt).toMatchObject({ format: 'preamble-v1' });
      expect(sourceRows.at(-1)).toMatchObject({ kind: 'run-ended', value: { outcome: 'finished', origin: 'provider' } });
      const sourcePage = await client.getMessages(sourceChatId);

      const chatId = fixture.newChatId();
      const childLedger = transcriptLedgerPath(fixture.dirs.workspace, chatId);
      const transport = OpenCodeTransportController.forFixture(fixture);
      const forkPath = `/session/${encodeURIComponent(native.agentSessionId)}/fork`;
      await transport.holdNextResponse(forkPath);
      const outcome = client.forkChat({ sourceChatId, chatId }).then(
        () => null,
        (error: unknown) => error,
      );
      const held = await transport.waitForResponseHeld(forkPath);
      let incompleteChild: string;
      try {
        const db = new Database(native.databasePath);
        try {
          const children = db.query<{ id: string }, [string]>('SELECT id FROM session WHERE id != ?').all(native.agentSessionId);
          expect(children).toHaveLength(1);
          incompleteChild = children[0]!.id;
          const removed = db.query<{ id: string }, [string, string]>(`
            DELETE FROM part
            WHERE session_id = ? AND json_extract(data, '$.text') = ?
            RETURNING id
          `).all(incompleteChild, providerInput);
          expect(removed).toHaveLength(1);
        } finally {
          db.close();
        }
      } finally {
        await transport.releaseResponse(held);
      }
      const failure = await outcome;
      expect(failure).toBeInstanceOf(GarconApiError);
      expect(failure).toMatchObject({
        status: 409,
        body: { errorCode: 'HISTORY_LOAD_FAILED', retryable: true },
      });
      const childPath = `/session/${encodeURIComponent(incompleteChild)}`;
      await transport.waitForRequest('GET', `${childPath}/message`);
      await transport.waitForRequest('DELETE', childPath);
      expect(readOpenCodeSessionCount(native.databasePath)).toBe(1);
      expect((await client.listChats()).sessions.map(({ id }) => id)).toEqual([sourceChatId]);
      if (existsSync(childLedger)) {
        const db = new Database(childLedger, { readonly: true });
        try {
          expect(db.query('SELECT view_id FROM transcript_views').all()).toEqual([]);
          expect(db.query('SELECT id FROM transcript_rows').all()).toEqual([]);
          expect(db.query('SELECT id FROM transcript_blocks').all()).toEqual([]);
        } finally {
          db.close();
        }
      }
      expect(await client.getMessages(sourceChatId)).toEqual(sourcePage);
      expect(probeTranscriptLedger(sourceLedger)).toEqual(sourceRows);

      const retried = await client.forkChat({ sourceChatId, chatId });
      expect(retried.chat.id).toBe(chatId);
      const fork = await openCodeNativeSession(fixture, chatId);
      expect(fork.agentSessionId).not.toBe(incompleteChild);
      expect(fork.agentSessionId).not.toBe(native.agentSessionId);
      expect(readOpenCodeSessionRows(fork).parts.map(({ data }) => data.text)).toContain(providerInput);
      const forkPage = await client.getMessages(chatId);
      expect(userContents(forkPage.messages)).toEqual([command]);
      expect(applicationTitles(forkPage)).toEqual([[PREAMBLE_TITLE]]);
      expectApplicationImmediatelyBefore(forkPage, command);
      expect(JSON.stringify(forkPage)).not.toContain(PREAMBLE_BODY);
      const forkInput = probeTranscriptLedger(childLedger).find(({ kind }) => kind === 'user-input');
      expect(forkInput?.value.preamblePrefixReceipt).toEqual(sourceInput?.value.preamblePrefixReceipt);
      model.assertSettled();
    }, { proxy: true });
  }, 120_000);

  test('[TLV5-PREAMBLE.09-OPENCODE-SCRIPTED-01] [TLV5-FORK.04-OPENCODE-SCRIPTED-01] delivers inherited preambles and only the selected frozen history to OpenCode', async () => {
    await withOpenCodePreambleFixture(async (fixture, { model, agentModel }) => {
      const bodyA = 'SYNTHETIC_INHERITED_PREAMBLE_A';
      const bodyB = 'SYNTHETIC_INHERITED_PREAMBLE_B';
      const firstId = await createGlobalPreamble(fixture, {
        enabled: true, title: 'First inherited instruction', content: `${bodyA} for {{chat_id}}`, scope: { type: 'global' },
      });
      const secondId = await createGlobalPreamble(fixture, {
        enabled: true, title: 'Second inherited instruction', content: `${bodyB} for {{chat_id}}`, scope: { type: 'global' },
      });
      const prefix = (chatId: string) => renderPreamblePrefix([`${bodyB} for ${chatId}`, `${bodyA} for ${chatId}`]);
      const sourceChatId = fixture.newChatId();
      const direct = fixture.directAgents.openAi;
      const early = 'Synthetic source input included in the fork';
      const late = 'Synthetic source input excluded by the fork cursor';
      const initialCursor = fixture.client.markEvents();
      const initial = await fixture.client.startDirectChat({
        chatId: sourceChatId, content: early, projectPath: fixture.dirs.project, agent: direct, orderedPreambleIds: [],
      });
      await waitForVisibleResponse({ fixture, chatId: sourceChatId, turnId: initial.turnId, marker: `echo:${early}`, afterIndex: initialCursor });
      const sourcePage = await fixture.client.getMessages(sourceChatId);
      const cutoff = sourcePage.messages.find(({ message }) => message.type === 'assistant-message')?.ordinal;
      if (cutoff === undefined) throw new Error('Expected a fork cursor at the first source reply.');
      const lateCursor = fixture.client.markEvents();
      const extra = await fixture.client.runDirectChat({ chatId: sourceChatId, content: late, agent: direct });
      await waitForVisibleResponse({ fixture, chatId: sourceChatId, turnId: extra.turnId, marker: `echo:${late}`, afterIndex: lateCursor });

      const selection = await fixture.client.get<ChatPreambleSelectionTargetResponse>(`/api/v1/chats/preambles?chatId=${sourceChatId}`);
      await fixture.client.put<UpdateChatPreambleSelectionResponse>('/api/v1/chats/preambles', {
        chatId: sourceChatId,
        transcriptViewId: sourcePage.transcriptViewId,
        clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        expectedRevision: selection.selection.revision, orderedPreambleIds: [secondId, firstId],
      });
      const source = (await fixture.client.listChats()).sessions.find(({ id }) => id === sourceChatId);
      if (!source) throw new Error('Source chat was not registered.');
      const switchRequest = {
        chatId: sourceChatId,
        clientRequestId: crypto.randomUUID(),
        handoff: {
          expectedAgentOwnershipEpoch: source.agentOwnershipEpoch,
          target: { agentId: 'opencode', model: agentModel, permissionMode: 'bypassPermissions', thinkingMode: 'none' },
        },
      } satisfies AgentHandoffCommandRequest;
      await fixture.client.post('/api/v1/chats/agent-handoff', switchRequest);
      expect((await fixture.client.getChatSnapshot(sourceChatId)).chat).toMatchObject({
        agentId: 'opencode', permissionMode: 'bypassPermissions',
      });

      const forkId = fixture.newChatId();
      await fixture.client.forkChat({
        sourceChatId, chatId: forkId, transcriptViewId: sourcePage.transcriptViewId,
        upToOrdinal: cutoff, allowHandoffFork: true,
      });
      const fullSource = [early, `echo:${early}`, late, `echo:${late}`];
      const proveFirstPrompt = async (
        chatId: string,
        command: string,
        history: readonly string[],
        start: () => Promise<{ turnId?: string }>,
      ) => {
        const index = model.markRequests();
        const cursor = fixture.client.markEvents();
        const reply = `Synthetic OpenCode reply for ${command}`;
        model.scriptTurn([chatCompletionsText(reply)]);
        const turn = await start();
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
        const requests = model.requestsSince(index);
        expect(requests).toHaveLength(1);
        expect(requests[0]?.lastUserText).toBe(expectedCarriedInput(history, `${prefix(chatId)}${command}`));
        return reply;
      };
      const forkPrompt = 'Synthetic first input to the frozen fork';
      const forkReply = await proveFirstPrompt(forkId, forkPrompt, fullSource.slice(0, 2), () =>
        fixture.client.runChat(scriptedOpenCodeRunRequest({ chatId: forkId, command: forkPrompt })));
      const inheritedTitles = ['Second inherited instruction', 'First inherited instruction'];
      const assertForkHistory = async () => {
        const history = await fixture.client.getMessages(forkId);
        expect(userContents(history.messages)).toEqual([early, forkPrompt]);
        expect(assistantContents(history.messages)).toEqual([`echo:${early}`, forkReply]);
        expect(applicationTitles(history)).toEqual([inheritedTitles]);
        expectApplicationImmediatelyBefore(history, forkPrompt, inheritedTitles);
        for (const body of [bodyA, bodyB]) {
          expect(JSON.stringify(history)).not.toContain(body);
        }
        return history.transcriptViewId;
      };
      const forkView = await assertForkHistory();
      await reloadUntilNativeContains(fixture, forkId, forkReply);
      expect(await assertForkHistory()).not.toBe(forkView);

      const continuationId = fixture.newChatId();
      const continuationPrompt = 'Synthetic first input to the continuation';
      await proveFirstPrompt(continuationId, continuationPrompt, fullSource, () =>
        fixture.client.post<{ turnId?: string }>('/api/v1/chats/handoff-run', {
          sourceChatId, chatId: continuationId, command: continuationPrompt,
          clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        }));

      const sourcePrompt = 'Synthetic first input to the switched owner';
      await proveFirstPrompt(sourceChatId, sourcePrompt, fullSource, () =>
        fixture.client.runChat(scriptedOpenCodeRunRequest({ chatId: sourceChatId, command: sourcePrompt })));
    });
  }, 120_000);
});

async function withOpenCodePreambleFixture(
  run: (fixture: IntegrationFixture, environment: ScriptedOpenCodeTestEnvironment) => Promise<void>,
  options: { proxy?: boolean } = {},
): Promise<void> {
  const environment = startScriptedOpenCodeTestEnvironment(options);
  let scenarioFailed = false;
  try {
    await withIntegrationFixture('preambles-scripted-opencode', (fixture) => run(fixture, environment), environment);
  } catch (error) {
    scenarioFailed = true;
    throw error;
  } finally {
    try {
      environment.dispose();
    } catch (error) {
      if (!scenarioFailed) throw error;
      console.error(error);
    }
  }
}

async function createGlobalPreamble(
  fixture: IntegrationFixture,
  preamble: PreambleDefinitionInput = {
    enabled: true,
    title: PREAMBLE_TITLE,
    content: PREAMBLE_BODY_TEMPLATE,
    scope: { type: 'global' },
  },
): Promise<string> {
  const catalog = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
  const { snapshot } = await fixture.client.post<PreamblesMutationResponse>('/api/v1/preambles', {
    expectedRevision: catalog.revision,
    preamble,
  });
  const added = snapshot.preambles.find(({ title }) => title === preamble.title);
  if (!added) throw new Error(`Preamble was not created: ${preamble.title}`);
  return added.id;
}

function applicationTitles(snapshot: ChatMessagesPage): string[][] {
  return snapshot.messages.flatMap(({ message }) => (
    message.type === 'transcript-notice' && message.detail?.type === 'preamble-application'
      ? [message.detail.preambles.map((preamble) => preamble.title)]
      : []
  ));
}

function expectApplicationImmediatelyBefore(
  snapshot: ChatMessagesPage,
  userContent: string,
  titles: string[] = [PREAMBLE_TITLE],
): void {
  const userIndex = snapshot.messages.findIndex(({ message }) => (
    message.type === 'user-message' && message.content === userContent
  ));
  expect(userIndex).toBeGreaterThan(0);
  expect(snapshot.messages[userIndex - 1]?.message).toMatchObject({
    type: 'transcript-notice',
    detail: {
      type: 'preamble-application',
      preambles: titles.map((title) => ({ title })),
    },
  });
}

function expectPrefixedPrompt(
  content: string | undefined,
  visiblePrompt: string,
  chatId: string,
): void {
  expect(content).toContain([
    `${PREAMBLE_BODY} for ${chatId}; literal {{chat_id}}`,
    '</garcon-preambles>',
    '',
    `<!-- garcon-preamble-input --> ${visiblePrompt}`,
  ].join('\n'));
}
