// Copy to plan-approval-probe.test.ts for the manual fixture measurement.
import { expect, test } from 'bun:test';
import { claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { liveClaudeRunRequest, liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

const plan = 'Inspect the fixture and summarize it.';
const approval = `User has approved your plan. You can now start coding. Start with updating your todo list if applicable\n\n## Approved Plan:\n${plan}`;

test.each(['acceptEdits', 'bypassPermissions'] as const)('resumes the Claude plan with %s', async (permissionMode) => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    environment.model.scriptTurn([claudeToolUse('toolu_plan', 'ExitPlanMode', { plan })]);
    environment.model.scriptTurn([claudeText('Synthetic approval reply')]);
    await withIntegrationFixture('plan-approval-probe', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const mark = client.markEvents();
      await client.startChat(liveClaudeStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: 'Prepare a plan', permissionMode: 'plan',
      }));
      await client.waitForTransientPermission(chatId, ({ message }) => message.type === 'permission-request'
        && message.requestedTool.type === 'exit-plan-mode-tool-use',
        { afterIndex: mark, timeoutMs: 20_000 });
      const resumeAt = client.markEvents();
      const resumed = await client.runChat(liveClaudeRunRequest({ chatId, command: approval, permissionMode }));
      expect(resumed.status).toBe('accepted');
      expect((await client.waitForTurnTerminal(chatId, resumed.turnId, { afterIndex: resumeAt })).type)
        .toBe('agent-run-finished');
      await client.waitForProcessing(chatId, false, { afterIndex: resumeAt });
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment });
  } finally {
    environment.dispose();
  }
}, 75_000);
