import { expect, test } from 'bun:test';
import { rename } from 'node:fs/promises';
import type { ChatDetailsResponse } from '../../../contract/chat-details.js';
import type { ChatListResponse } from '../../../contract/chat-list.js';
import { parseNativeSessionStatus, type StartChatCommandResponse } from '../../../contract/chat-command-contracts.js';
import { withE2eFixture } from '../../support/e2e-fixture.js';
import { SpaDriver } from '../../support/spa-driver.js';

test('a delayed pre-native chat list cannot leave Reload hidden after startup', async () => {
  await withE2eFixture('chat-reload-capability', async (fixture) => {
    const app = new SpaDriver(fixture.page, fixture.integration);
    await app.open();
    await fixture.waitForSpaWebSocket();
    await fixture.page.evaluate(() => {
      const originalFetch = globalThis.fetch.bind(globalThis);
      let held = false;
      const released = new Promise<void>((resolve) => {
        document.addEventListener('release-pre-native-list', () => resolve(), { once: true });
      });
      const gatedFetch = async (input: RequestInfo | URL, init?: RequestInit) => {
        const path = new URL(input instanceof Request ? input.url : String(input), location.href).pathname;
        const response = await originalFetch(input, init);
        if (path === '/api/v1/chats/start' && response.ok) {
          const started = await response.clone().json() as StartChatCommandResponse;
          document.documentElement.dataset.startHasNativeHistory = String(started.chat?.canReloadFromNativeHistory);
        }
        if (path !== '/api/v1/chats' || !response.ok) return response;
        const snapshot = await response.clone().json() as ChatListResponse;
        if (snapshot.sessions.length === 0) return response;
        if (held) {
          document.documentElement.dataset.refreshedNativeHistory = String(snapshot.sessions[0]?.canReloadFromNativeHistory);
          return response;
        }
        held = true;
        for (const chat of snapshot.sessions) chat.canReloadFromNativeHistory = false;
        document.documentElement.dataset.preNativeListHeld = 'true';
        await released;
        return new Response(JSON.stringify(snapshot), { status: response.status, headers: response.headers });
      };
      Object.defineProperty(globalThis, 'fetch', { configurable: true, writable: true, value: gatedFetch });
    });

    await app.startOpenAiDirectChat('Synthetic startup projection regression');
    await app.waitForAssistantMessageContaining('echo:Synthetic startup projection regression');
    await app.waitForChatProcessing(false);
    await fixture.page.waitForFunction(() => document.documentElement.dataset.preNativeListHeld === 'true');
    expect(await fixture.page.evaluate(() => document.documentElement.dataset.startHasNativeHistory)).toBe('true');
    await fixture.page.evaluate(() => document.dispatchEvent(new Event('release-pre-native-list')));
    await fixture.page.waitForFunction(() => document.documentElement.dataset.refreshedNativeHistory === 'true');
    await app.openWorkspaceWindowActions();
    await app.waitForMenuItemEnabled('Reload from native history');
    await app.clickMenuItem('Reload from native history');
    await app.waitForDialogButtonEnabled('Replace transcript');
    await app.clickDialogButton('Replace transcript');
    await fixture.page.waitForFunction(() => document.querySelector('[role="dialog"]') === null);
    await app.waitForAssistantMessageContaining('echo:Synthetic startup projection regression');
    fixture.assertNoBrowserErrors();
  }, { executionBackend: 'local' });
}, 60_000);

test('a missing transcript leaves recovery optional and allows the same session to resume', async () => {
  await withE2eFixture('chat-session-resume', async (fixture) => {
    const { client, directAgents, executionDirs } = fixture.integration;
    const chatId = fixture.integration.newChatId();
    const start = await client.startDirectChat({
      chatId, agent: directAgents.openAi, projectPath: executionDirs.project, content: 'Synthetic prior input',
    });
    expect((await client.waitForTurnTerminal(chatId, start.turnId)).type).toBe('agent-run-finished');
    const details = () => client.get<ChatDetailsResponse>(`/api/v1/chats/details?chatId=${chatId}`);
    const { transcriptSource, agentSessionId } = await details();
    if (transcriptSource?.kind !== 'filesystem-path' || !agentSessionId) throw new Error('Missing Direct session');
    const path = transcriptSource.value;
    await rename(path, `${path}.aside`);
    const status = parseNativeSessionStatus(
      await client.post<unknown>('/api/v1/chats/native-session-status', { chatId }),
    );
    expect(status.availability).toBe('missing');

    const app = new SpaDriver(fixture.page, fixture.integration);
    await app.openChat(chatId);
    await fixture.waitForSpaWebSocket();
    await app.openWorkspaceWindowActions();
    await app.waitForMenuItemEnabled('Continue with fresh session');
    expect(await fixture.page.$('[data-composer-availability-notice="session-missing"]')).toBeNull();
    await app.clickMenuItem('Continue with fresh session');
    await app.waitForDialogButtonEnabled('Cancel');
    await app.clickDialogButton('Cancel');
    await fixture.page.waitForFunction(() => document.querySelector('[role="dialog"]') === null);

    await rename(`${path}.aside`, path);
    await app.sendComposer('Synthetic follow-up');
    await app.waitForAssistantMessageContaining('echo:Synthetic follow-up');
    await app.waitForChatProcessing(false);
    expect((await details()).agentSessionId).toBe(agentSessionId);
    fixture.assertNoBrowserErrors();
  }, { executionBackend: 'local' });
}, 60_000);
