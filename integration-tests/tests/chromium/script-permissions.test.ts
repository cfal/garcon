import { test } from 'bun:test';
import { join } from 'node:path';
import { expect } from 'playwright/test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { setExecutorScriptRules } from '../../support/garcon-script.js';
import { LedgerFixture } from '../../support/ledger-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { AssistantMessage, parseGarconScriptResultContent } from '../../../contract/chat-types.js';

const chatPolicyPath = '/api/v1/chats/script-permissions';
const chatPolicyUrl = (chatId: string) => `${chatPolicyPath}?${new URLSearchParams({ chatId })}`;

test('a live script approval stays in its chat feed and a revoked session grant prompts again', async () => {
  await withChromiumFixture('script-approval-feed', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const { client, directAgents, executionDirs, fakeProviders } = integration;
    await setExecutorScriptRules(integration, { read_chat: 'ask' });

    const source = integration.newChatId();
    const target = integration.newChatId();
    for (const chatId of [source, target]) {
      const turn = await client.startDirectChat({
        chatId, content: 'Synthetic approval context', projectPath: executionDirs.project, agent: directAgents.openAi,
      });
      await client.waitForTurnTerminal(chatId, turn.turnId);
    }
    await page.setViewportSize({ width: 1680, height: 900 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${source}`);
    const feed = page.locator('[data-chat-feed-content]');
    const request = feed.getByText('Script approval required', { exact: true });
    const deny = feed.getByRole('button', { name: 'Deny', exact: true });
    const readPolicy = () => client.get<ChatScriptPolicySnapshot>(chatPolicyUrl(source));
    const requestRead = async (prompt: string) => {
      const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
      const { turnId } = await client.runDirectChat({ chatId: source, content: prompt, agent: directAgents.openAi });
      if (!turnId) throw new Error('Expected originating turn');
      await held.received;
      expect(held.releaseText(`<garcon-script>read_chat("${target}")</garcon-script>`)).toBe(true);
      return turnId;
    };
    await expect(page.locator('[data-conversation-panel-chat-id]').first()).toBeVisible();
    const turnId = await requestRead('Synthetic approval probe');

    phase('observing the real invalidation and returning to the pending operation');
    await expect(request).toBeVisible();
    const pending = (await readPolicy()).approval;
    expect(pending).not.toBeNull();
    await page.locator(`[data-sidebar-virtual-row="${target}"] button`).first().click();
    await expect(request).toHaveCount(0);
    await page.locator(`[data-sidebar-virtual-row="${source}"] button`).first().click();
    await expect(request).toBeVisible();

    phase('denying only the current request');
    await deny.click();
    await expect(request).toHaveCount(0);
    const failedGroup = feed.getByRole('button', { name: 'Execute garcon-script Script failed', exact: true });
    await expect(failedGroup).toBeVisible();
    await failedGroup.click();
    const outcome = page.locator('[data-garcon-script-result="error"]');
    await expect(outcome).toContainText('USER_DENIED');
    await expect.poll(async () => (await readPolicy()).approval).toBeNull();
    await client.waitForTurnTerminal(source, turnId);

    phase('granting and reusing the exact session approval');
    const grantedTurn = await requestRead('Synthetic session grant');
    const allowSession = feed.getByRole('button', { name: 'Allow for this session', exact: true });
    await expect(allowSession).toBeEnabled();
    const approval = (await readPolicy()).approval;
    expect(approval?.allowsSession).toBe(true);
    const [decision] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'POST'
        && new URL(response.url()).pathname === `${chatPolicyPath}/decision`),
      allowSession.click(),
    ]);
    expect(decision.ok()).toBe(true);
    expect(decision.request().postDataJSON()).toEqual({
      chatId: source, approvalId: approval?.approvalId, decision: 'allow-session',
    });
    await expect(feed.locator('[data-garcon-script-result="ok"]')).toHaveCount(0);
    const okGroup = feed.getByRole('button', { name: 'Execute garcon-script', exact: true }).first();
    await expect(okGroup).toBeVisible();
    await okGroup.click();
    await expect(feed.locator('[data-garcon-script-result="ok"]')).toBeVisible();
    await client.waitForTurnTerminal(source, grantedTurn);
    const { sessionGrants } = await readPolicy();
    expect(sessionGrants).toHaveLength(1);
    const [grant] = sessionGrants;
    expect(grant.operation).toEqual(approval?.operation);

    const reusedTurn = await requestRead('Synthetic reuse of the session grant');
    const countSuccesses = async () => (await client.getMessages(source)).messages.filter(({ message }) =>
      message.type === 'tool-result'
      && parseGarconScriptResultContent(message.content)?.status === 'ok',
    ).length;
    await expect.poll(countSuccesses).toBe(2);
    await client.waitForTurnTerminal(source, reusedTurn);
    await expect(request).toHaveCount(0);
    expect((await readPolicy()).sessionGrants).toEqual([grant]);

    phase('revoking the session grant and prompting for the same read again');
    const grants = page.getByRole('button', { name: 'Session approvals (1)', exact: true });
    await grants.click();
    await expect(page.getByRole('heading', { name: 'Script approvals for this session' })).toBeVisible();
    const [revoked] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'POST'
        && new URL(response.url()).pathname === `${chatPolicyPath}/revoke`),
      page.getByRole('button', { name: `Revoke ${grant.operation.summary}`, exact: true }).click(),
    ]);
    expect(revoked.ok()).toBe(true);
    expect(revoked.request().postDataJSON()).toEqual({ chatId: source, grantId: grant.grantId });
    await expect(grants).toHaveCount(0);
    expect((await readPolicy()).sessionGrants).toEqual([]);

    const retryTurn = await requestRead('Synthetic read after revocation');
    await expect(request).toBeVisible();
    const next = (await readPolicy()).approval;
    expect(next).toMatchObject({ allowsSession: true, operation: grant.operation });
    expect(next?.approvalId).not.toBe(approval?.approvalId);
    await deny.click();
    await expect(request).toHaveCount(0);
    await client.waitForTurnTerminal(source, retryTurn);
    expect(await countSuccesses()).toBe(2);
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'local' });
}, 120_000);

test('a paged script orphan loads its request without moving the viewport', async () => {
  await withChromiumFixture('script-orphan-load', async ({ page, context, integration, assertNoBrowserErrors }, phase) => {
    const { client, directAgents, executionDirs } = integration;
    const chatId = integration.newChatId();
    const started = await client.startDirectChat({
      chatId, content: 'Synthetic orphan context', projectPath: executionDirs.project, agent: directAgents.openAi,
    });
    await client.waitForTurnTerminal(chatId, started.turnId);

    phase('seeding a script request outside the latest page and its outcome near the tail');
    const transcript = await client.getMessages(chatId, { limit: 50 });
    const requestOrdinal = transcript.lastOrdinal + 1;
    const invocationId = '12345678-1234-4123-8123-123456789abc';
    await integration.restartGarcon({
      beforeStart: async () => {
        const store = new LedgerFixture(join(integration.dirs.workspace, 'transcript-ledgers'));
        try {
          const view = store.currentView(chatId);
          if (view?.viewId !== transcript.transcriptViewId) throw new Error('Synthetic transcript view changed');
          const at = '2026-01-01T00:00:00.000Z';
          const filler = (index: number) => ({
            kind: 'provider-row' as const,
            at,
            message: new AssistantMessage(at, index < 45 ? `Context ${index} `.repeat(80) : `Synthetic orphan filler ${index}`),
          });
          store.append(chatId, view.viewId, [
            {
              kind: 'notice', at, message: 'Agent requested a script',
              detail: {
                type: 'script-request', invocationId, kind: 'ordinary',
                source: { code: 'return "Synthetic orphan value"' },
              },
            },
            ...Array.from({ length: 50 }, (_, index) => filler(index)),
            {
              kind: 'notice', at, message: 'Script completed.',
              detail: {
                type: 'script-outcome', invocationId, requestViewId: view.viewId, requestOrdinal,
                status: 'ok', returnKind: 'value', effectCount: 0,
              },
            },
            ...Array.from({ length: 12 }, (_, index) => filler(50 + index)),
          ]);
        } finally {
          store.close();
        }
      },
    });

    await page.setViewportSize({ width: 1280, height: 700 });
    await context.addInitScript(seedLocalSettings, { combineToolUseMessages: false });
    const earlierRequests: string[] = [];
    page.on('request', (request) => {
      const url = new URL(request.url());
      if (request.method() === 'GET' && url.pathname === '/api/v1/chats/messages'
        && url.searchParams.get('chatId') === chatId && url.searchParams.has('beforeOrdinal')) {
        earlierRequests.push(request.url());
      }
    });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const feed = page.locator('[data-chat-scroll-viewport]');
    const sizer = page.locator('[data-chat-virtual-sizer]');
    await expect.poll(async () => Number(await sizer.getAttribute('data-chat-transcript-first-ordinal'))).toBeGreaterThan(requestOrdinal);
    await expect(feed).toHaveAttribute('aria-busy', 'false');
    await expect(feed.locator('[data-garcon-script-tool]')).toHaveCount(0);
    const orphan = feed.locator('[data-garcon-script-orphan-result="ok"]');
    await feed.hover();
    await page.mouse.wheel(0, -400);
    await expect(orphan).toBeVisible();
    await expect(feed.locator('[data-garcon-script-tool]')).toHaveCount(0);
    const loadRequest = feed.getByRole('button', { name: 'Load request', exact: true });
    await expect(loadRequest).toBeVisible();
    await expect(loadRequest).toBeEnabled();

    await expect(loadRequest).toBeInViewport();
    const anchorText = await page.evaluate(() => {
      const viewport = document.querySelector<HTMLElement>('[data-chat-scroll-viewport]');
      if (!viewport) return null;
      const bounds = viewport.getBoundingClientRect();
      const visible: string[] = [];
      for (const row of viewport.querySelectorAll<HTMLElement>('[data-chat-message-type="assistant-message"]')) {
        const rect = row.getBoundingClientRect();
        const text = row.textContent?.trim() ?? '';
        if (text.startsWith('Synthetic orphan filler') && rect.top >= bounds.top + 8 && rect.bottom <= bounds.bottom - 8) {
          visible.push(text);
        }
      }
      return visible[Math.floor(visible.length / 2)] ?? null;
    });
    if (!anchorText) throw new Error('Expected a visible synthetic transcript row');
    const anchor = feed.getByText(anchorText, { exact: true });
    const before = await anchor.boundingBox();
    if (!before) throw new Error('Expected a measured transcript anchor');

    phase('loading the request through real earlier-page paging');
    await loadRequest.evaluate((button) => {
      button.addEventListener('click', () => performance.mark('load-request'), { capture: true, once: true });
    });
    expect(earlierRequests).toEqual([]);
    const [earlierResponse] = await Promise.all([
      page.waitForResponse((response) => earlierRequests.includes(response.url())),
      loadRequest.click(),
    ]);
    expect(earlierResponse.status()).toBe(200);
    const clickedAt = await page.evaluate(() => performance.timeOrigin + performance.getEntriesByName('load-request')[0].startTime);
    expect(earlierResponse.request().timing().startTime).toBeGreaterThanOrEqual(clickedAt);
    const earlierPage = await earlierResponse.json();
    expect(earlierPage.messages).toContainEqual(expect.objectContaining({
      ordinal: requestOrdinal, message: expect.objectContaining({ type: 'garcon-script-tool-use' }),
    }));
    await expect(feed.locator('[data-garcon-script-orphan-result]')).toHaveCount(0);
    await expect(feed.getByRole('button', { name: 'Load request', exact: true })).toHaveCount(0);
    await expect.poll(async () => {
      const box = await anchor.boundingBox();
      return box ? Math.abs(box.y - before.y) : Number.POSITIVE_INFINITY;
    }).toBeLessThan(2);
    await expect(anchor).toBeInViewport();
    await expect(feed.locator('[data-garcon-script-orphan-result]')).toHaveCount(0);

    phase('verifying the paired command and outcome');
    await feed.evaluate((element) => {
      element.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -100 }));
      element.scrollTop = 0;
      element.dispatchEvent(new Event('scroll', { bubbles: true }));
    });
    const command = feed.locator('[data-garcon-script-tool]');
    await expect(command).toBeVisible();
    await expect(command.locator('[data-garcon-script-result="ok"]')).toBeVisible();
    await expect(command).toContainText('Value returned');
    await expect(command).toContainText('return "Synthetic orphan value"');
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'local' });
}, 180_000);

test('a real script approval stays visible and actionable when script tool calls are hidden', async () => {
  await withChromiumFixture('hidden-script-approval', async ({ page, context, integration, assertNoBrowserErrors }, phase) => {
    const { client, directAgents, executionDirs, fakeProviders } = integration;
    await setExecutorScriptRules(integration, { read_chat: 'ask' });
    const source = integration.newChatId();
    const target = integration.newChatId();
    for (const chatId of [source, target]) {
      const turn = await client.startDirectChat({
        chatId, content: 'Synthetic hidden script context', projectPath: executionDirs.project, agent: directAgents.openAi,
      });
      await client.waitForTurnTerminal(chatId, turn.turnId);
    }
    await page.setViewportSize({ width: 1280, height: 800 });
    await context.addInitScript(seedLocalSettings, {
      hiddenToolTypes: ['garcon-script-tool-use', 'garcon-script-update'],
    });
    await page.goto(`${integration.garcon.baseUrl}/chat/${source}`);
    const feed = page.locator('[data-chat-feed-content]');
    const request = feed.getByText('Script approval required', { exact: true });
    const readPolicy = () => client.get<ChatScriptPolicySnapshot>(chatPolicyUrl(source));
    await expect(page.locator('[data-conversation-panel-chat-id]').first()).toBeVisible();

    await page.setViewportSize({ width: 390, height: 844 });
    phase('requesting a real script approval with script tool calls hidden');
    const prompt = 'Synthetic hidden script approval';
    const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
    const { turnId } = await client.runDirectChat({ chatId: source, content: prompt, agent: directAgents.openAi });
    if (!turnId) throw new Error('Expected originating turn');
    await held.received;
    expect(held.releaseText(`<garcon-script>read_chat("${target}")</garcon-script>`)).toBe(true);
    await expect(request).toBeVisible();
    await expect(feed.getByText(prompt, { exact: true })).toBeVisible();
    await expect(feed.locator('[data-garcon-script-tool]')).toHaveCount(0);
    await expect(feed.locator('[data-garcon-script-result]')).toHaveCount(0);
    await expect(feed.getByRole('button', { name: 'Execute garcon-script', exact: true })).toHaveCount(0);
    const allowOnce = feed.getByRole('button', { name: 'Allow once', exact: true });
    await expect(allowOnce).toBeVisible();
    await expect(allowOnce).toBeEnabled();
    await expect(allowOnce).toBeInViewport();
    await expect(feed.getByRole('button', { name: 'Allow for this session', exact: true })).toBeVisible();
    expect(await feed.evaluate(element => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
    const pending = (await readPolicy()).approval;
    expect(pending).not.toBeNull();
    const pendingTranscript = await client.getMessages(source, { limit: 100 });
    expect(pendingTranscript.messages.some(({ message }) => message.type === 'garcon-script-tool-use')).toBe(true);
    const pendingScript = pendingTranscript.messages.find(({ message }) => message.type === 'garcon-script-tool-use');
    if (!pendingScript || pendingScript.message.type !== 'garcon-script-tool-use') {
      throw new Error('Expected the pending script request');
    }
    const pendingToolId = pendingScript.message.toolId;
    const pendingRequestViewId = pendingTranscript.transcriptViewId;
    const pendingRequestOrdinal = pendingScript.ordinal;

    phase('approving the visible request');
    const [decision] = await Promise.all([
      page.waitForResponse((response) => response.request().method() === 'POST'
        && new URL(response.url()).pathname === `${chatPolicyPath}/decision`),
      allowOnce.click(),
    ]);
    expect(decision.status()).toBe(200);
    expect(decision.request().postDataJSON()).toEqual({
      chatId: source, approvalId: pending?.approvalId, decision: 'allow-once',
    });
    await expect(request).toHaveCount(0);
    await client.waitForTurnTerminal(source, turnId);
    await expect.poll(async () => (await readPolicy()).approval).toBeNull();
    await expect.poll(async () => {
      const transcript = await client.getMessages(source, { limit: 100 });
      return transcript.messages.some(({ message }) => {
        if (message.type !== 'tool-result' || message.toolId !== pendingToolId) return false;
        const content = parseGarconScriptResultContent(message.content);
        return content !== null
          && content.status === 'ok'
          && content.requestViewId === pendingRequestViewId
          && content.requestOrdinal === pendingRequestOrdinal;
      });
    }, { timeout: 15_000 }).toBe(true);
    await expect(feed.locator('[data-garcon-script-tool]')).toHaveCount(0);
    await expect(feed.locator('[data-garcon-script-result]')).toHaveCount(0);
    await expect(feed.locator('[data-garcon-script-orphan-result]')).toHaveCount(0);
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'local' });
}, 120_000);
