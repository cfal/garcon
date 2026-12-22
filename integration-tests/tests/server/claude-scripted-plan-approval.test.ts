import { expect, test } from 'bun:test';
import { join } from 'node:path';
import { claudeModelInputText, claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { liveClaudeRunRequest, liveClaudeStartRequest } from '../../support/live-claude.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

const plan = 'Inspect the fixture and summarize it.';
const approval = `User has approved your plan. You can now start coding. Start with updating your todo list if applicable\n\n## Approved Plan:\n${plan}`;

test.each(['acceptEdits', 'bypassPermissions'] as const)('resumes the Claude plan with %s', async (permissionMode) => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('claude-scripted-plan-approval', async (fixture) => {
      environment.model.scriptTurn((request) => {
        const filename = /[\\/]plans[\\/]([\w-]+\.md)\b/.exec(claudeModelInputText(request))?.[1];
        if (!filename) throw new Error('Claude did not specify a plan file.');
        return [claudeToolUse('toolu_write_plan', 'Write', {
          file_path: join(fixture.executionDirs.home, '.claude', 'plans', filename),
          content: plan,
        })];
      });
      environment.model.scriptTurn([claudeToolUse('toolu_plan', 'ExitPlanMode', {})]);
      environment.model.scriptTurn([claudeText('Synthetic approval reply')]);
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const mark = client.markEvents();
      await client.startChat(liveClaudeStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: 'Prepare a plan', permissionMode: 'plan',
      }));
      const { message } = await client.waitForTransientPermission(chatId, () => true, {
        afterIndex: mark, timeoutMs: 20_000,
      });
      expect(message).toMatchObject({
        type: 'permission-request',
        requestedTool: { type: 'exit-plan-mode-tool-use', toolId: 'toolu_plan', plan },
      });
      const submitApproval = () =>
        client.runChat(liveClaudeRunRequest({ chatId, command: approval, permissionMode }));
      const runStatuses = () => client.exchanges()
        .filter((exchange) => exchange.method === 'POST' && exchange.path === '/api/v1/chats/run')
        .map((exchange) => exchange.status);
      expect(await rejectionOf(submitApproval())).toMatchObject({ status: 409, body: { errorCode: 'SESSION_BUSY' } });
      expect(runStatuses()).toEqual([409]);
      const stopAt = client.markEvents();
      await client.stopChat({ chatId, clientRequestId: crypto.randomUUID(), agentId: 'claude' });
      await client.waitForProcessing(chatId, false, { afterIndex: stopAt });
      const resumeAt = client.markEvents();
      const resumed = await submitApproval();
      expect(resumed.status).toBe('accepted');
      expect(runStatuses()).toEqual([409, 202]);
      expect((await client.waitForTurnTerminal(chatId, resumed.turnId, { afterIndex: resumeAt })).type)
        .toBe('agent-run-finished');
      await client.waitForProcessing(chatId, false, { afterIndex: resumeAt });
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment });
  } finally {
    environment.dispose();
  }
}, 75_000);
