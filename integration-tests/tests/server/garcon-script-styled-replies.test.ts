import { expect, test } from 'bun:test';
import { parseChatId } from '../../../contract/chat-id.js';
import { type ChatMessage, type UserMessage } from '../../../contract/chat-types.js';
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
const findings = (child: string) => `<garcon-message from="${child}">\nSynthetic findings\n</garcon-message>`;

function isReport(message: ChatMessage): message is UserMessage {
  return message.type === 'user-message' && message.presentation?.replyFrom !== undefined;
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
    const child = started.value as { chat_id: string };
    expect(started.value).not.toHaveProperty('turn_id');
    const turnId = (started.effects as { turnId?: string }[]).at(-1)?.turnId;
    expect(typeof turnId).toBe('string');
    expect((await client.waitForTurnTerminal(child.chat_id, turnId)).type).toBe('agent-run-finished');

    async function report(source: string) {
      const request = openAi.holdNext({ lastUserText: 'Synthetic report request' });
      const turn = await client.runDirectChat({
        chatId: child.chat_id, content: 'Synthetic report request', agent: fixture.directAgents.openAi,
      });
      await withTimeout(request.received, 15_000, () => 'Missing child report request');
      const parentCursor = client.markEvents();
      const result = await completeScript(fixture, child.chat_id, turn.turnId, request, source);
      expect(result).toMatchObject({ status: 'ok', value: { delivery: 'started' } });
      expect(result.value).not.toHaveProperty('turn_id');
      expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex: parentCursor })).type).toBe('agent-run-finished');
    }

    await report(styledReport);
    expect(await reports()).toMatchObject([{
      content: findings(child.chat_id), presentation: { ...custom, replyFrom: parseChatId(child.chat_id) },
    }]);
    await report('return reply_parent("Synthetic collapsed findings", collapsible=True)');
    await report('return reply_parent("Synthetic plain findings")');
    await client.updateSessionName(child.chat_id, 'Audit & review');
    await report('return reply_parent("""Forwarded reply\n<garcon-message>\nOne\n</garcon-message>""")');
    await report('return reply_parent("ID only", hide_name=True)');
    await report('return reply_parent("No attributes", hide_chat_id=True, hide_name=True)');
    await report('return reply_parent("</garcon-message>" * 3614 + "xx", hide_chat_id=True, hide_name=True)');
    const delivered = await reports();
    expect(delivered.map(message => message.content)).toEqual([
      findings(child.chat_id),
      `<garcon-message from="${child.chat_id}">\nSynthetic collapsed findings\n</garcon-message>`,
      `<garcon-message from="${child.chat_id}">\nSynthetic plain findings\n</garcon-message>`,
      `<garcon-message from="${child.chat_id}" name="Audit &amp; review">\nForwarded reply\n<garcon-message>\nOne\n&lt;/garcon-message>\n</garcon-message>`,
      `<garcon-message from="${child.chat_id}">\nID only\n</garcon-message>`,
      '<garcon-message>\nNo attributes\n</garcon-message>',
      `<garcon-message>\n${'&lt;/garcon-message>'.repeat(3614)}xx\n</garcon-message>`,
    ]);
    for (const row of delivered) expect(row.presentation?.replyFrom).toBe(parseChatId(child.chat_id));
    expect(delivered[1]).toMatchObject({
      presentation: { origin: 'cli', disclosure: 'collapsed', replyFrom: parseChatId(child.chat_id) },
    });
    expect(delivered[2]?.presentation).toEqual({ origin: 'cli', replyFrom: parseChatId(child.chat_id) });
    expect(openAi.requests().some(request => request.lastUserText.includes(findings(child.chat_id)))).toBe(true);
    await fixture.restartGarcon();
    expect(await parentReports(fixture.client, parent)()).toEqual(delivered);
  }, { prepareControllerWorkspace });
}, 60_000);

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
          status: 'ok', value: { delivery: 'steered' },
        });
        expect(resultFromModelInput(received.lastUserText).value).not.toHaveProperty('turn_id');
        const input = await withTimeout(steered.requested, 15_000, () => 'Missing steered parent request');
        expect(input.lastUserText).toContain(findings(launch.chat_id));
        const acknowledged = client.markEvents();
        expect(report.releaseText('Synthetic receipt acknowledged.')).toBe(true);
        steered.release();
        receipt.release();
        expect((await client.waitForTurnTerminal(launch.chat_id, undefined, { afterIndex: acknowledged })).type).toBe('agent-run-finished');
        expect((await client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
        expect(await parentReports(client, chatId)()).toMatchObject([{
          content: findings(launch.chat_id), presentation: { ...custom, replyFrom: parseChatId(launch.chat_id) },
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
