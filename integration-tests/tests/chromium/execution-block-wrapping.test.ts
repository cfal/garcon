import { expect, test } from 'bun:test';
import { join } from 'node:path';
import { BashToolUseMessage, ExecToolUseMessage } from '../../../contract/chat-types.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { LedgerFixture } from '../../support/ledger-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';

const LONG_PUNCTUATION = `return "${'.'.repeat(80)}"`;

test('execution blocks wrap long punctuation inside a phone viewport', async () => {
  await withChromiumFixture('execution-block-wrapping', async ({ page, context, integration, assertNoBrowserErrors }, phase) => {
    const { client, directAgents, executionDirs } = integration;
    const chatId = integration.newChatId();
    const started = await client.startDirectChat({
      chatId, content: 'Synthetic wrapping context', projectPath: executionDirs.project, agent: directAgents.openAi,
    });
    await client.waitForTurnTerminal(chatId, started.turnId);

    phase('seeding one block of each kind');
    await integration.restartGarcon({
      beforeStart: async () => {
        const store = new LedgerFixture(join(integration.dirs.workspace, 'transcript-ledgers'));
        try {
          const view = store.currentView(chatId);
          if (!view) throw new Error('Missing synthetic transcript view');
          const at = '2026-01-01T00:00:00.000Z';
          store.append(chatId, view.viewId, [
            { kind: 'provider-row', at, message: new BashToolUseMessage(at, 'bash-1', LONG_PUNCTUATION) },
            { kind: 'provider-row', at, message: new ExecToolUseMessage(at, 'exec-1', LONG_PUNCTUATION, 'javascript') },
            {
              kind: 'notice', at, message: 'Agent requested a script',
              detail: {
                type: 'script-request', invocationId: '12345678-1234-4123-8123-123456789abc', kind: 'ordinary',
                source: { code: LONG_PUNCTUATION },
              },
            },
          ]);
        } finally {
          store.close();
        }
      },
    });

    phase('measuring each block');
    await context.addInitScript(seedLocalSettings, { combineToolUseMessages: false });
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const blocks = page.locator('[data-chat-feed-content] code.code-highlight');
    await blocks.nth(2).waitFor();
    const overflow = await blocks.evaluateAll(nodes => nodes.map(node => node.scrollWidth - node.clientWidth));
    expect(overflow).toEqual([0, 0, 0]);
    assertNoBrowserErrors();
  });
}, 60_000);
