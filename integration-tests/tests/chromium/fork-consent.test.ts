import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { Response } from 'playwright';
import { expect as browserExpect } from 'playwright/test';
import type { ForkChatCommandRequest, ForkChatResponse } from '../../../common/chat-command-contracts.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { restartWithSeededChat } from '../../support/persisted-chat.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

test('[TLV5-FORK.02-CHROMIUM-01] requires consent before retrying an unmaterialized native fork', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withChromiumFixture('fork-consent', async ({ page, integration, withExpectedConsoleErrors, assertNoBrowserErrors }, markPhase) => {
      const sourceChatId = integration.newChatId();
      const agentSessionId = crypto.randomUUID();
      const nativePath = join(integration.executionDirs.home, `${agentSessionId}.jsonl`);
      const nativeRows = ['mode', 'queue-operation', 'last-prompt'];
      await writeFile(nativePath, nativeRows.map(type => JSON.stringify({ type, sessionId: agentSessionId })).join('\n') + '\n');
      await restartWithSeededChat(integration, sourceChatId, {
        agentId: 'claude',
        model: 'haiku',
        permissionMode: 'bypassPermissions',
        thinkingMode: 'low',
        agentSessionId,
        nativeSession: { ownerId: 'claude', schemaVersion: 1, value: { path: nativePath, agentSessionId } },
      });
      const { client } = integration;
      const source = await client.getMessages(sourceChatId);
      await page.goto(`${integration.garcon.baseUrl}/chat/${sourceChatId}`);
      const editor = page.locator('[data-composer] textarea');
      const send = page.locator('[data-composer]').getByRole('button', { name: 'Send message', exact: true });
      const dialog = page.getByRole('dialog', { name: 'Fork without native history?' });

      const isFork = (response: Response) =>
        response.request().method() === 'POST' && new URL(response.url()).pathname === '/api/v1/chats/fork';
      const attempt = async () => withExpectedConsoleErrors([
        /Failed to load resource: the server responded with a status of 409 .*/,
      ], async () => {
        const declined = page.waitForResponse(isFork);
        await editor.fill('/fork ');
        await send.click();
        const response = await declined;
        expect(response.status()).toBe(409);
        expect(await response.json()).toMatchObject({ errorCode: 'TRANSCRIPT_NOT_YET_PERSISTED' });
        await browserExpect(dialog).toBeVisible();
        const body = response.request().postDataJSON() as ForkChatCommandRequest;
        expect(body.sourceChatId).toBe(sourceChatId);
        expect(typeof body.chatId).toBe('string');
        expect(typeof body.clientRequestId).toBe('string');
        expect(body.allowHandoffFork).not.toBe(true);
        return body;
      });

      markPhase('declining before any fork is created');
      const declined = await attempt();
      await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
      await browserExpect(dialog).toHaveCount(0);
      expect((await client.listChats()).sessions.map(chat => chat.id)).toEqual([sourceChatId]);
      expect((await client.getMessages(sourceChatId)).transcriptViewId).toBe(source.transcriptViewId);

      markPhase('accepting the exact retried fork');
      const refused = await attempt();
      expect(refused.chatId).not.toBe(declined.chatId);
      const accepted = page.waitForResponse(isFork);
      await dialog.getByRole('button', { name: 'Fork anyway', exact: true }).click();
      const result = await accepted;
      expect(result.ok()).toBe(true);
      expect(result.request().postDataJSON()).toEqual({ ...refused, allowHandoffFork: true });
      const child = await result.json() as ForkChatResponse;
      expect(child.chat.id).toBe(refused.chatId);
      expect((await client.getMessages(child.chat.id)).messages).toEqual(source.messages);
      expect((await client.getMessages(sourceChatId)).transcriptViewId).toBe(source.transcriptViewId);
      expect((await client.listChats()).sessions.map(chat => chat.id).sort()).toEqual([sourceChatId, child.chat.id].sort());
      await browserExpect(dialog).toHaveCount(0);
      assertNoBrowserErrors();
      environment.model.assertSettled();
    }, undefined, { serverEnvironment: environment.serverEnvironment });
  } finally {
    environment.dispose();
  }
}, 120_000);
