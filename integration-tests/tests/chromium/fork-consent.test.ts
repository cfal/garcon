import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { Response } from 'playwright';
import { expect as browserExpect } from 'playwright/test';
import type { ApiProviderManagement } from '../../../contract/api-providers.js';
import type { ForkChatCommandRequest, ForkChatResponse, ForkRunCommandRequest } from '../../../contract/chat-command-contracts.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { claudeText } from '../../support/fake-claude-model.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { restartWithImportedChat, waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

const forkRoute = '**/api/v1/chats/fork';
const isFork = (response: Response) =>
  response.request().method() === 'POST' && new URL(response.url()).pathname === '/api/v1/chats/fork';

test('[TLV5-FORK.02-CHROMIUM-01] requires consent before retrying an unmaterialized native fork', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withChromiumFixture('fork-consent', async ({ page, integration, withExpectedConsoleErrors, assertNoBrowserErrors }, markPhase) => {
      const sourceChatId = integration.newChatId();
      const agentSessionId = crypto.randomUUID();
      const nativePath = join(integration.executionDirs.home, `${agentSessionId}.jsonl`);
      const nativeRows = ['mode', 'queue-operation', 'last-prompt'];
      await writeFile(nativePath, nativeRows.map(type => JSON.stringify({ type, sessionId: agentSessionId })).join('\n') + '\n');
      await restartWithImportedChat(integration, sourceChatId, {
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
      await dialog.getByRole('button', { name: 'Continue in a fresh session if needed', exact: true }).click();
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

test('[TLV5-L08.02-CHROMIUM-01] refuses a held message fork after Reload replaces its view', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withChromiumFixture('fork-view-replacement', async ({ page, integration, withExpectedConsoleErrors }, markPhase) => {
      const { client } = integration;
      const chatId = integration.newChatId();
      const answer = 'Synthetic reply retained across Reload';
      environment.model.scriptTurn([claudeText(answer)]);
      const turn = await client.startChat(liveClaudeStartRequest({
        chatId,
        projectPath: integration.executionDirs.project,
        command: 'Synthetic fork source',
        permissionMode: 'bypassPermissions',
      }));
      await client.waitForTurnTerminal(chatId, turn.turnId);
      const binding = await waitForPersistedNativeSession({
        directories: integration.dirs, chatId, agentId: 'claude',
      });
      const nativePath = binding.nativeSession?.value.path;
      if (typeof nativePath !== 'string') throw new Error('No persisted Claude transcript');
      await browserExpect.poll(async () => Bun.file(nativePath).text()).toContain(answer);
      const old = await client.getMessages(chatId);
      const assistant = old.messages.find(row => row.message.type === 'assistant-message');
      if (!assistant) throw new Error('No assistant row to fork');

      await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
      const originalRow = page.locator(`[data-chat-row-id="${old.transcriptViewId}:${assistant.ordinal}"]`);
      const held = new Deferred<ForkChatCommandRequest>();
      const release = new Deferred<void>();
      let requestCount = 0;
      await page.route(forkRoute, async (route) => {
        requestCount += 1;
        if (requestCount === 1) {
          held.resolve(route.request().postDataJSON() as ForkChatCommandRequest);
          await release.promise;
        }
        await route.continue();
      });

      try {
        markPhase('holding the fork bound to the rendered assistant row');
        await originalRow.locator('[data-slot="context-menu-trigger"]').click({ button: 'right' });
        await page.getByRole('menuitem', { name: 'Fork at message', exact: true }).click();
        const request = await withTimeout(held.promise, 20_000, () => 'No held fork at message');
        expect(request.sourceChatId).toBe(chatId);
        expect(request.transcriptViewId).toBe(old.transcriptViewId);
        expect(request.upToOrdinal).toBe(assistant.ordinal);

        markPhase('installing the replacement before sending the obsolete request');
        const reloaded = await client.reloadChat(chatId);
        expect(reloaded.transcriptViewId).not.toBe(old.transcriptViewId);
        const replacement = await client.getMessages(chatId);
        const retainedAssistant = replacement.messages.find(row => row.message.type === 'assistant-message');
        if (!retainedAssistant) throw new Error('Reload did not retain the native answer');
        const newAddress = `${replacement.transcriptViewId}:${retainedAssistant.ordinal}`;
        await browserExpect(page.locator(`[data-chat-row-id="${newAddress}"]`)).toContainText(answer);
        await browserExpect(originalRow).toHaveCount(0);

        markPhase('observing the typed refusal with no guessed or consented retry');
        await withExpectedConsoleErrors([
          /Failed to load resource: the server responded with a status of 409 .*/,
        ], async () => {
          const stale = page.waitForResponse(isFork);
          release.resolve();
          const response = await stale;
          expect(response.status()).toBe(409);
          expect(await response.json()).toMatchObject({ errorCode: 'STALE_TRANSCRIPT_VIEW' });
          await browserExpect(page.getByText(/^Failed to fork chat:/)).toBeVisible();
        });
        expect(requestCount).toBe(1);
        expect((await client.listChats()).sessions.map(chat => chat.id)).toEqual([chatId]);
        expect(await client.getMessages(chatId)).toEqual(replacement);
        await browserExpect(page.getByRole('dialog', { name: 'Fork without native history?' })).toHaveCount(0);
        environment.model.assertSettled();
      } finally {
        release.resolve();
        await page.unroute(forkRoute);
      }
    }, undefined, { serverEnvironment: environment.serverEnvironment });
  } finally {
    environment.dispose();
  }
}, 120_000);

test('prompted fork sends the displayed source and restores the draft after a stale refusal', async () => {
  await withChromiumFixture('fork-run-stale', async ({ page, integration, withExpectedConsoleErrors }) => {
    const { client } = integration;
    const sourceChatId = integration.newChatId();
    const agent = integration.directAgents.openAi;
    const turn = await client.startDirectChat({
      chatId: sourceChatId, content: 'Synthetic fork source', projectPath: integration.executionDirs.project, agent,
    });
    await client.waitForTurnTerminal(sourceChatId, turn.turnId);
    const { chat } = await client.getChatSnapshot(sourceChatId);
    const { transcriptViewId } = await client.getMessages(sourceChatId);
    const { providers } = await client.get<ApiProviderManagement>('/api/v1/api-providers');
    const provider = providers.find(entry => entry.id === agent.provider.providerId);
    if (!provider) throw new Error('Missing synthetic provider');
    const attempts: ForkRunCommandRequest[] = [];
    await page.route('**/api/v1/chats/fork-run', async route => {
      const body = route.request().postDataJSON() as ForkRunCommandRequest;
      attempts.push(body);
      await route.continue({ postData: JSON.stringify({
        ...body, expectedSource: { ...body.expectedSource, permissionMode: 'bypassPermissions' },
      }) });
    });
    await page.goto(`${integration.garcon.baseUrl}/chat/${sourceChatId}`);
    const editor = page.locator('[data-composer] textarea');
    await browserExpect(page.locator(`[data-chat-row-id^="${transcriptViewId}:"]`).first()).toBeVisible();
    const draft = '/fork Synthetic child prompt';
    await editor.fill(draft);
    await withExpectedConsoleErrors([/Failed to load resource: the server responded with a status of 409 .*/], async () => {
      const refusal = page.waitForResponse('**/api/v1/chats/fork-run');
      await page.locator('[data-composer]').getByRole('button', { name: 'Send message', exact: true }).click();
      const response = await refusal;
      expect(response.status()).toBe(409);
      expect(await response.json()).toMatchObject({ errorCode: 'STALE_TRANSCRIPT_VIEW' });
      await browserExpect(page.getByText(/Review the latest chat and settings, then retry \/fork/)).toBeVisible();
      await browserExpect(editor).toHaveValue(draft);
    });
    expect(attempts).toEqual([{
      sourceChatId, chatId: expect.any(String), command: 'Synthetic child prompt',
      clientRequestId: expect.any(String), clientMessageId: expect.any(String),
      expectedSource: {
        agentId: agent.agentId, agentOwnershipEpoch: chat.agentOwnershipEpoch, transcriptViewId,
        executorId: client.executorId, projectPath: chat.projectPath, permissionMode: 'default',
        model: agent.provider.model, apiProviderId: provider.id, modelEndpointId: agent.provider.endpointId,
        modelProtocol: agent.provider.protocol, providerRevision: provider.revision,
      },
    }]);
    expect((await client.listChats()).sessions.map(entry => entry.id)).toEqual([sourceChatId]);
  });
}, 120_000);
