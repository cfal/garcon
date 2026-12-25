import { expect, test } from 'bun:test';
import { parseGarconScriptResultContent, TranscriptNoticeMessage, type ChatMessage } from '../../../contract/chat-types.js';
import { runCli, withCliFixture } from '../../support/cli-fixture.js';
import { codexAssistantMessage } from '../../support/fake-codex-model.js';
import { withTimeout } from '../../support/deferred.js';
import {
  completeScript, directScriptRunner, prepareScriptWorkspace, resultFromModelInput, scriptKeywords,
} from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { liveCodexStartRequest } from '../../support/live-codex.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';

const prepareControllerWorkspace = prepareScriptWorkspace();
const custom = {
  origin: 'cli', style: 'custom',
  customStyle: { lightAccent: '#abcdef', darkAccent: '#123456' },
  title: 'Synthetic review', disclosure: 'collapsed',
};
const styledReport = 'return reply_parent("Synthetic findings", color="ABCDEF,#123456", title="Synthetic review", collapsible=True)';
const findings = 'Synthetic findings';

function isReport(message: ChatMessage): message is TranscriptNoticeMessage {
  return message.type === 'transcript-notice' && message.detail?.type === 'inter-agent-message-received';
}

function parentReports(client: IntegrationFixture['client'], parent: string) {
  return async () => (await client.getMessages(parent)).messages
    .map(({ message }) => message)
    .filter(isReport);
}

test('a child report reaches an idle parent with its title, color and collapsed state, or plain', async () => {
  await withIntegrationFixture('script-styled-report-start', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const parent = fixture.newChatId();
    const run = directScriptRunner(fixture, parent, 'report request');
    const reports = parentReports(client, parent);
    const started = await run('return start_child_chat(prompt="Synthetic assignment")');
    expect(started.status).toBe('ok');
    const child = started.value as { chat_id: string; turn_id: string };
    expect((await client.waitForTurnTerminal(child.chat_id, child.turn_id)).type).toBe('agent-run-finished');

    async function report(source: string) {
      const request = openAi.holdNext({ lastUserText: 'Synthetic report request' });
      const turn = await client.runDirectChat({
        chatId: child.chat_id, content: 'Synthetic report request', agent: fixture.directAgents.openAi,
      });
      await withTimeout(request.received, 15_000, () => 'Missing child report request');
      const result = await completeScript(fixture, child.chat_id, turn.turnId, request, source);
      expect(result).toMatchObject({ status: 'ok', value: { delivery: 'started' } });
      const reply = result.value as { turn_id: string };
      expect((await client.waitForTurnTerminal(parent, reply.turn_id)).type).toBe('agent-run-finished');
    }

    await report(styledReport);
    expect(await reports()).toMatchObject([{
      content: findings,
      detail: { type: 'inter-agent-message-received', fromChatId: child.chat_id, presentation: custom },
    }]);
    await report('return reply_parent("Synthetic collapsed findings", collapsible=True)');
    await report('return reply_parent("Synthetic plain findings")');
    const delivered = await reports();
    expect(delivered.map(message => message.content)).toEqual([
      findings,
      'Synthetic collapsed findings',
      'Synthetic plain findings',
    ]);
    expect(delivered[1]).toMatchObject({
      detail: { presentation: { origin: 'cli', disclosure: 'collapsed' } },
    });
    expect(delivered[2]?.detail).toEqual({
      type: 'inter-agent-message-received', fromChatId: child.chat_id,
    });
    expect(openAi.requests().some(request => request.lastUserText.includes(findings))).toBe(true);
  }, { prepareControllerWorkspace });
}, 60_000);

test('a reply waiting behind Stop reaches the parent once without being lost or repeated', async () => {
  await withIntegrationFixture('script-styled-report-stop', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const parent = fixture.newChatId();
    const run = directScriptRunner(fixture, parent, 'stopped parent setup');
    const started = await run('return start_child_chat(prompt="Synthetic assignment")');
    const child = started.value as { chat_id: string; turn_id: string };
    expect((await client.waitForTurnTerminal(child.chat_id, child.turn_id)).type).toBe('agent-run-finished');

    const busyPrompt = 'Synthetic busy parent';
    const heldParent = openAi.holdNext({ lastUserText: busyPrompt });
    const busyTurn = await client.runDirectChat({
      chatId: parent, content: busyPrompt, agent: fixture.directAgents.openAi,
    });
    await withTimeout(heldParent.received, 15_000, () => 'Missing busy parent request');

    const body = 'Synthetic waiting reply';
    const envelope = `<garcon-message from="${child.chat_id}">\n${body}\n</garcon-message>`;
    const waitingReply = openAi.holdNext({ lastUserText: envelope });
    const reportRequest = openAi.holdNext({ lastUserText: 'Synthetic stopped parent report' });
    const reportTurn = await client.runDirectChat({
      chatId: child.chat_id, content: 'Synthetic stopped parent report', agent: fixture.directAgents.openAi,
    });
    await withTimeout(reportRequest.received, 15_000, () => 'Missing child report request');
    const result = await completeScript(
      fixture, child.chat_id, reportTurn.turnId, reportRequest, `return reply_parent(${JSON.stringify(body)})`,
      async () => {
        const aborted = heldParent.expectAbort();
        const stopped = await withTimeout(
          client.stopChat({ chatId: parent, clientRequestId: crypto.randomUUID() }),
          5_000,
          () => 'Stop waited behind the pending parent reply',
        );
        expect(stopped.outcome).toBe('interrupt-requested');
        await aborted;
        expect(await client.waitForTurnTerminal(parent, busyTurn.turnId))
          .toMatchObject({ type: 'agent-run-finished', outcome: 'interrupted' });
      },
    );
    expect(result).toMatchObject({ status: 'ok', value: { delivery: 'started' } });
    const reply = result.value as { turn_id: string };
    expect((await withTimeout(waitingReply.received, 15_000, () => 'Missing queued parent reply')).lastUserText)
      .toBe(envelope);
    waitingReply.releaseText('Synthetic reply consumed');
    expect((await client.waitForTurnTerminal(parent, reply.turn_id)).type).toBe('agent-run-finished');

    expect(openAi.requests().filter(request => request.lastUserText === envelope)).toHaveLength(1);
    expect(await parentReports(client, parent)()).toMatchObject([{
      content: body,
      detail: { type: 'inter-agent-message-received', fromChatId: child.chat_id },
    }]);
    expect((await client.getExecutionControl(parent)).queue.entries).toEqual([]);
  }, { prepareControllerWorkspace });
}, 90_000);

test('unattended add_row needs no rule locally and refuses Ask for another chat', async () => {
  await withCliFixture('script-unattended-add-row', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const agent = fixture.directAgents.openAi;
    const parent = fixture.newChatId();
    const other = fixture.newChatId();
    for (const chatId of [parent, other]) {
      const opening = openAi.holdNext({ lastUserText: 'Synthetic unattended chat' });
      const turn = await client.startDirectChat({
        chatId, content: 'Synthetic unattended chat', projectPath: fixture.executionDirs.project, agent,
      });
      await withTimeout(opening.received, 15_000, () => 'Missing the opening turn');
      expect(opening.releaseText('Synthetic opening answer')).toBe(true);
      expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
    }
    const source = [
      '<garcon-script>',
      'add_row("Synthetic unattended note")',
      `return add_chat_row("${other}", "Synthetic cross-chat note")`,
      '</garcon-script>',
    ].join('\n');
    const request = openAi.holdNext({ lastUserText: source });
    const resumed = runCli(fixture, ['resume', parent, '--model', agent.provider.model, source]);
    await withTimeout(request.received, 15_000, () => 'Missing the unattended turn');
    expect(request.releaseText(source)).toBe(true);
    expect((await resumed).exitCode).toBe(0);
    await client.waitForProcessing(parent, false);
    await client.waitForTurnTerminal(parent);
    const rows = async (chatId: string) => (await client.getMessages(chatId)).messages
      .map(({ message }) => message)
      .filter(message => message.type === 'cli-row');
    expect((await rows(parent)).map(message => message.content)).toEqual(['Synthetic unattended note']);
    expect(await rows(other)).toEqual([]);
    const result = (await client.getMessages(parent)).messages
      .map(({ message }) => message)
      .filter(message => message.type === 'tool-result')
      .map(message => parseGarconScriptResultContent(message.content))
      .find(content => content !== null);
    expect(result).toMatchObject({
      status: 'error', code: 'PERMISSION_DENIED', denialCause: 'turn-profile', effectCount: 1,
    });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ manage_chats: 'ask' }) });
}, 90_000);

test('a styled child report steers a running parent with its title, color and collapsed state', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const { model } = environment;
  try {
    await withIntegrationFixture('codex-script-styled-report', async fixture => {
      const { client, directAgents: { openAi: target }, fakeProviders: { openAi } } = fixture;
      const chatId = fixture.newChatId();
      const childPrompt = 'Synthetic child task';
      const child = openAi.holdNext({ lastUserText: childPrompt });
      const report = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
      model.scriptTurn([codexAssistantMessage([
        '<garcon-script>',
        `child = start_child_chat(${scriptKeywords({
          prompt: childPrompt, agent_id: target.agentId, provider_id: target.provider.providerId,
          model: target.provider.model, permission_mode: 'default',
        })})`,
        'return child',
        '</garcon-script>',
      ].join('\n'))]);
      const receipt = model.scriptHeldStreamTurn([codexAssistantMessage('Before report')]);
      const steered = model.scriptHeldTurn([codexAssistantMessage('Report acknowledged')]);
      try {
        const afterIndex = client.markEvents();
        const started = await client.startChat(liveCodexStartRequest({
          chatId, projectPath: fixture.executionDirs.project,
          command: 'Start the child', permissionMode: 'bypassPermissions',
        }));
        if (!started.turnId) throw new Error('Missing parent turn ID');
        await withTimeout(child.received, 15_000, () => 'Missing child request');
        const launchRequest = await withTimeout(receipt.requested, 15_000, () => 'Missing launch receipt');
        const launch = resultFromModelInput(launchRequest.lastUserText).value as { chat_id: string };
        expect(child.releaseText(`<garcon-script>\n${styledReport}\n</garcon-script>`)).toBe(true);
        const received = await withTimeout(report.received, 15_000, () => 'Missing report receipt');
        expect(resultFromModelInput(received.lastUserText)).toMatchObject({
          status: 'ok', value: { turn_id: expect.any(String), delivery: 'steered' },
        });
        const input = await withTimeout(steered.requested, 15_000, () => 'Missing steered parent request');
        expect(input.lastUserText).toContain(findings);
        const acknowledged = client.markEvents();
        expect(report.releaseText('Synthetic receipt acknowledged.')).toBe(true);
        steered.release();
        receipt.release();
        expect((await client.waitForTurnTerminal(launch.chat_id, undefined, { afterIndex: acknowledged })).type).toBe('agent-run-finished');
        expect((await client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
        expect(await parentReports(client, chatId)()).toMatchObject([{
          content: findings,
          detail: { type: 'inter-agent-message-received', fromChatId: launch.chat_id, presentation: custom },
        }]);
        model.assertSettled();
      } finally {
        child.releaseText('Synthetic cleanup');
        report.releaseText('Synthetic cleanup');
        receipt.release();
        steered.release();
      }
    }, {
      serverEnvironment: environment.serverEnvironment,
      prepareWorkspace: environment.prepareWorkspace,
      prepareControllerWorkspace,
    });
  } finally {
    await environment.dispose();
  }
}, 90_000);
