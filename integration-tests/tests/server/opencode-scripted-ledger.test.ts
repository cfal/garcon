import { describe, expect, test } from 'bun:test';
import { chatCompletionsText, chatCompletionsToolUse } from '../../support/fake-chat-completions-model.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { waitForVisibleResponse } from '../../support/live-agent.js';
import type { OpenCodeRequestObservation } from '../../support/opencode-process-supervisor.js';
import { OpenCodeTransportController } from '../../support/opencode-transport-controller.js';
import {
  openCodeNativeSession,
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';

function dispatchRows(request: OpenCodeRequestObservation) {
  if (!request.ledger || 'error' in request.ledger) {
    throw new Error(`No transcript snapshot for ${request.method} ${request.path}: ${JSON.stringify(request.ledger)}`);
  }
  return request.ledger.rows;
}

function assertCommittedInput(
  request: OpenCodeRequestObservation,
  clientMessageId: string,
  content: string,
  steer: boolean,
) {
  const admitted = dispatchRows(request).filter((row) => row.clientMessageId === clientMessageId);
  expect(admitted).toHaveLength(1);
  expect(admitted[0]).toMatchObject({
    kind: 'user-input',
    value: { clientMessageId, steer, message: { type: 'user-message', content } },
  });
}

async function withLedgerFixture(
  name: string,
  run: (fixture: IntegrationFixture, environment: ScriptedOpenCodeTestEnvironment) => Promise<void>,
): Promise<void> {
  const environment = startScriptedOpenCodeTestEnvironment({ proxy: true });
  try {
    await withIntegrationFixture(name, (fixture) => run(fixture, environment), {
      resolveServerEnvironment: environment.resolveServerEnvironment,
      prepareWorkspace: environment.prepareWorkspace,
      afterGarconStop: environment.afterGarconStop,
      extraDiagnostics: environment.extraDiagnostics,
    });
  } finally {
    environment.dispose();
  }
}

describe.skipIf(process.platform !== 'linux')('OpenCode scripted ledger', () => {
  test('[TLV5-L04.01-OPENCODE-SCRIPTED-01] commits exact input before OpenCode start and resume dispatch', async () => {
    await withLedgerFixture('opencode-ledger-start', async (fixture, { model }) => {
      const chatId = fixture.newChatId();
      const transport = OpenCodeTransportController.forFixture(fixture);
      const ledger = transcriptLedgerPath(fixture.dirs.workspace, chatId);
      await transport.observeDispatchLedger(ledger);
      const initial = 'Synthetic initial OpenCode ledger input';
      const reply = 'Synthetic initial OpenCode ledger reply';
      const toolOutput = 'synthetic-opencode-cts-tool';
      model.scriptTurn([chatCompletionsToolUse('opencode_cts_tool', 'bash', { command: `printf %s ${toolOutput}` })]);
      model.scriptTurn([chatCompletionsText(reply)]);
      const start = scriptedOpenCodeStartRequest({ chatId, projectPath: fixture.dirs.project, command: initial });
      const firstCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(start);
      const { agentSessionId } = await openCodeNativeSession(fixture, chatId);
      const session = await transport.waitForRequest('POST', '/session');
      expect(session.path).toBe('/session');
      assertCommittedInput(session, start.clientMessageId, initial, false);
      const messagePath = `/session/${agentSessionId}/message`;
      assertCommittedInput(await transport.waitForRequest('POST', messagePath), start.clientMessageId, initial, false);

      await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: reply, afterIndex: firstCursor });
      const firstRows = probeTranscriptLedger(ledger);
      const sessionRows = firstRows.filter(({ kind }) => kind === 'session');
      expect(sessionRows).toHaveLength(1);
      const firstOutput = firstRows.find(({ kind }) => kind === 'provider-row');
      expect(firstOutput?.ordinal).toBeGreaterThan(sessionRows[0]!.ordinal);
      const tool = firstRows.find(({ kind, value }) => kind === 'provider-row' && value.type === 'bash-tool-use');
      expect(tool?.value).toMatchObject({ command: `printf %s ${toolOutput}` });
      const result = firstRows.find(({ kind, value }) => kind === 'provider-row' && value.type === 'tool-result');
      expect(result?.value.toolId).toBe(tool?.value.toolId);
      expect(result?.ordinal).toBeGreaterThan(tool!.ordinal);
      const answer = firstRows.find(({ kind, value }) => kind === 'provider-row' && value.content === reply);
      expect(answer?.ordinal).toBeGreaterThan(result!.ordinal);
      expect(firstRows.at(-1)).toMatchObject({ kind: 'run-ended', value: { outcome: 'finished' } });
      expect(firstRows.at(-1)!.ordinal).toBeGreaterThan(answer!.ordinal);

      const resumed = 'Synthetic resumed OpenCode ledger input';
      const resumedReply = 'Synthetic resumed OpenCode ledger reply';
      model.scriptTurn([chatCompletionsText(resumedReply)]);
      const resume = scriptedOpenCodeRunRequest({ chatId, command: resumed });
      const resumeCursor = fixture.client.markEvents();
      const second = await fixture.client.runChat(resume);
      await waitForVisibleResponse({ fixture, chatId, turnId: second.turnId, marker: resumedReply, afterIndex: resumeCursor });
      const dispatches = (await transport.requests()).filter(({ method, path }) => method === 'POST' && path === messagePath);
      expect(dispatches).toHaveLength(2);
      assertCommittedInput(dispatches[1]!, resume.clientMessageId, resumed, false);
      const settled = probeTranscriptLedger(ledger);
      expect(settled.slice(0, firstRows.length)).toEqual(firstRows);
      expect(settled.filter(({ kind }) => kind === 'session')).toEqual(sessionRows);
    });
  }, 120_000);

  test('[TLV5-L04.02-OPENCODE-SCRIPTED-01] commits exact steer input before OpenCode prompt-async dispatch', async () => {
    await withLedgerFixture('opencode-ledger-steer', async (fixture, { model }) => {
      const chatId = fixture.newChatId();
      const transport = OpenCodeTransportController.forFixture(fixture);
      await transport.observeDispatchLedger(transcriptLedgerPath(fixture.dirs.workspace, chatId));
      const held = model.scriptHeldTurn([
        chatCompletionsToolUse('opencode_steer_tool', 'bash', { command: 'printf %s synthetic-steer-output' }),
      ]);
      const cursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: 'Synthetic held OpenCode ledger input',
      }));
      const reply = 'Synthetic steered OpenCode ledger reply';
      const steer = {
        chatId, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        content: 'Synthetic OpenCode ledger steer input',
      };
      try {
        await held.requested;
        const { agentSessionId } = await openCodeNativeSession(fixture, chatId);
        expect(await fixture.client.steer(steer)).toMatchObject({ status: 'accepted', turnId: first.turnId });
        const attempt = await transport.waitForRequest('POST', `/session/${agentSessionId}/prompt_async`);
        assertCommittedInput(attempt, steer.clientMessageId, steer.content, true);
        expect(dispatchRows(attempt).some(({ kind }) => kind === 'run-ended')).toBe(false);
        model.scriptTurn([chatCompletionsText(reply)]);
      } finally {
        held.release();
      }
      await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: reply, afterIndex: cursor });
      expect(model.requests()).toHaveLength(2);
      expect(model.requests()[1]?.lastUserText).toBe(steer.content);
    });
  }, 120_000);
});
