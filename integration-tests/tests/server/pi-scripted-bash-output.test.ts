import { expect, test } from 'bun:test';
import { messagesOfType } from '../../support/chat-assertions.js';
import { chatCompletionsText, chatCompletionsToolUse } from '../../support/fake-chat-completions-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { reloadUntilNativeContains, waitForVisibleResponse } from '../../support/live-agent.js';
import { piNativeSession, scriptedPiStartRequest, startScriptedPiTestEnvironment } from '../../support/scripted-pi.js';

test('keeps a successful Bash result when Pi cannot save the full output', async () => {
  const environment = startScriptedPiTestEnvironment({ extensionSource: `
import { join } from 'node:path';
export default function (pi) {
  pi.on('session_start', (_event, ctx) => {
    process.env.TMPDIR = join(ctx.cwd, 'missing-output-directory');
    pi.setActiveTools(['bash']);
  });
}
` });
  try {
    const toolId = 'truncated-bash';
    const warning = 'Could not save the full output';
    const reply = 'truncated output received';
    environment.model.scriptTurn([chatCompletionsToolUse(toolId, 'bash', {
      command: "yes 'synthetic output' | head -n 3000; printf '%s\\n' synthetic-tail",
    })]);
    environment.model.scriptTurn((request) => {
      const output = request.toolResults.find((result) => result.toolCallId === toolId)?.content;
      expect(output).toContain('synthetic-tail');
      expect(output).toContain(warning);
      return [chatCompletionsText(reply)];
    });
    await withIntegrationFixture('pi-scripted-bash-spill-failure', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedPiStartRequest({
        chatId, projectPath: fixture.dirs.project, command: 'produce synthetic output',
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      const { messages } = await fixture.client.getMessages(chatId);
      expect(messagesOfType(messages, 'bash-tool-use')).toEqual([expect.objectContaining({ toolId })]);
      const results = messagesOfType(messages, 'tool-result');
      expect(results).toEqual([
        expect.objectContaining({ toolId, isError: false }),
      ]);
      expect(JSON.stringify(results[0]?.content)).toContain('synthetic-tail');
      expect(JSON.stringify(results[0]?.content)).toContain(warning);
      const native = await piNativeSession(fixture, chatId);
      expect(await Bun.file(native.path).text()).toContain('"fullOutputError":');
      await reloadUntilNativeContains(fixture, chatId, reply);
      const reloaded = (await fixture.client.getMessages(chatId)).messages;
      expect(messagesOfType(reloaded, 'bash-tool-use')).toEqual(messagesOfType(messages, 'bash-tool-use'));
      expect(messagesOfType(reloaded, 'tool-result')).toEqual(results);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
  } finally {
    environment.dispose();
  }
}, 120_000);
