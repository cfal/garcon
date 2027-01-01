import { test } from 'bun:test';
import { join } from 'node:path';
import { writeFile } from 'node:fs/promises';
import { expect, type Locator, type Page } from 'playwright/test';
import { withChromiumFixture, type ChromiumFixture } from '../../support/chromium-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { directScriptRunner, prepareScriptWorkspace, resultFromModelInput, setExecutorScriptRules } from '../../support/garcon-script.js';
import { claudeText } from '../../support/fake-claude-model.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { LedgerFixture } from '../../support/ledger-fixture.js';
import { seedCurrentWorkspace } from '../../support/current-workspace.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { SCRIPT_PERMISSION_KEYS, cliPreset, scriptPreset, type ChatScriptPolicySnapshot, type WorkspaceScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { AssistantMessage, parseGarconScriptResultContent } from '../../../contract/chat-types.js';

const chatPolicyPath = '/api/v1/chats/script-permissions';
const chatPolicyUrl = (chatId: string) => `${chatPolicyPath}?${new URLSearchParams({ chatId })}`;

type ScriptChoice = 'executor' | 'off' | 'read-only' | 'standard' | 'privileged' | 'custom';

const scriptChoice = (page: Page, name: ScriptChoice) => page.locator(`[data-script-permission-choice="${name}"]`);
const pickerSurface = (page: Page) =>
  page.locator('[data-slot="chat-script-picker-popover"], [data-slot="chat-script-picker-dialog"]')
    .or(page.getByRole('menu', { name: 'Script permissions', exact: true }));
const pickerTrigger = (page: Page) => page.locator('[data-composer]:visible button[data-chat-script-picker]');
const settingsOverflow = (page: Page) => page.locator('[data-composer]:visible [data-composer-overflow="settings"]');
const overflowEntry = (page: Page) => page.locator('[role="menuitem"][data-composer-control="script-permission"]');
const isPolicyWrite = (method: string, url: string) => method === 'PUT' && new URL(url).pathname === chatPolicyPath;

const chatPolicy = (integration: ChromiumFixture['integration'], chatId: string) =>
  integration.client.get<ChatScriptPolicySnapshot>(chatPolicyUrl(chatId));

function policyRequestIdentity(snapshot: ChatScriptPolicySnapshot) {
  const { chatId, transcriptViewId, agentOwnershipEpoch, policyRevision } = snapshot;
  return { chatId, transcriptViewId, agentOwnershipEpoch, policyRevision };
}

function policyWrites(page: Page) {
  const bodies: unknown[] = [];
  page.on('request', (request) => {
    if (isPolicyWrite(request.method(), request.url())) bodies.push(request.postDataJSON());
  });
  return bodies;
}

const policyResponse = (page: Page) => page.waitForResponse((response) =>
  isPolicyWrite(response.request().method(), response.url()));

const settleLayout = (page: Page) => page.evaluate(() => new Promise<void>((resolve) =>
  requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));

async function seedChat(integration: ChromiumFixture['integration'], chatId: string, content: string) {
  const turn = await integration.client.startDirectChat({
    chatId, content, projectPath: integration.executionDirs.project, agent: integration.directAgents.openAi,
  });
  await integration.client.waitForTurnTerminal(chatId, turn.turnId);
  await integration.client.waitForProcessing(chatId, false);
}

async function openPicker(page: Page): Promise<Locator> {
  const trigger = pickerTrigger(page);
  if (await trigger.isVisible()) await trigger.click();
  else {
    await settingsOverflow(page).click();
    await expect(overflowEntry(page)).toBeEnabled();
    await overflowEntry(page).click();
  }
  const surface = pickerSurface(page);
  await expect(surface).toBeVisible();
  return surface;
}

async function expectPickerSelection(page: Page, selection: string) {
  const trigger = pickerTrigger(page);
  if (await trigger.isVisible()) {
    await expect(trigger).toBeEnabled();
    await expect(trigger).toHaveAttribute('aria-label', `Script permissions: ${selection}`);
    return;
  }
  await settingsOverflow(page).click();
  const entry = overflowEntry(page);
  await expect(entry).toBeEnabled();
  await expect(entry).toHaveAccessibleName(`Script permissions: ${selection}`);
  await page.keyboard.press('Escape');
}

test('a live script approval stays in its chat feed and a revoked session grant prompts again', async () => {
  await withChromiumFixture('script-approval-feed', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const { client, directAgents, executionDirs, fakeProviders } = integration;
    await setExecutorScriptRules(integration, { read_chats: 'ask' });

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
    const denyRead = async (turnId: string) => {
      expect(await client.waitForTurnTerminal(source, turnId)).toMatchObject({ type: 'agent-run-finished' });
      const transcript = await client.getMessages(source);
      const script = transcript.messages.findLast(({ message }) => message.type === 'garcon-script-tool-use');
      if (!script) throw new Error('Expected the pending script request');
      const followUp = fakeProviders.openAi.holdNext({
        matchesLastUserText: text => text.startsWith('<garcon-script-result>'),
      });
      await deny.click();
      await expect(request).toHaveCount(0);
      const received = await withTimeout(followUp.received, 15_000, () => 'Missing denied Script follow-up');
      expect(resultFromModelInput(received.lastUserText)).toMatchObject({
        requestViewId: transcript.transcriptViewId, requestOrdinal: script.ordinal,
        status: 'error', error: { code: 'USER_DENIED' },
      });
      const cursor = client.markEvents();
      expect(followUp.releaseText('Synthetic denial acknowledged.')).toBe(true);
      const terminal = await client.waitForTurnTerminal(source, undefined, { afterIndex: cursor });
      expect(terminal.type).toBe('agent-run-finished');
      expect(terminal.turnId).toBeTruthy();
      expect(terminal.turnId).not.toBe(turnId);
    };
    await expect(page.locator('[data-conversation-panel-chat-id]').first()).toBeVisible();
    const turnId = await requestRead('Synthetic approval probe');

    phase('observing the real invalidation and returning to the pending operation');
    await expect(request).toBeVisible();
    const pending = (await readPolicy()).approval;
    expect(pending).not.toBeNull();
    await expect(feed.locator(`time[datetime="${pending!.requestedAt}"]`)).toBeVisible();
    await client.waitForTurnTerminal(source, turnId);
    const content = 'Synthetic later message';
    const reply = 'Synthetic distinctive later reply';
    const laterHeld = fakeProviders.openAi.holdNext({ lastUserText: content });
    const later = await client.runDirectChat({ chatId: source, content, agent: directAgents.openAi });
    await laterHeld.received;
    const cursor = client.markEvents();
    expect(laterHeld.releaseText(reply)).toBe(true);
    expect((await client.waitForTurnTerminal(source, later.turnId, { afterIndex: cursor })).type)
      .toBe('agent-run-finished');
    await expect(request).toBeVisible();
    await expect.poll(() => page.evaluate(({ content, reply }) => {
      const feed = document.querySelector('[data-chat-feed-content]');
      if (!feed) return false;
      const byText = (text: string) =>
        Array.from(feed.querySelectorAll('div, p, span')).filter(el => el.textContent === text).at(-1);
      const card = byText('Script approval required');
      const message = byText(content);
      const answer = byText(reply);
      if (!card || !message || !answer) return false;
      const top = card.getBoundingClientRect().top;
      return top >= message.getBoundingClientRect().bottom
        && top >= answer.getBoundingClientRect().bottom;
    }, { content, reply })).toBe(true);
    await page.locator(`[data-sidebar-virtual-row="${target}"] button`).first().click();
    await expect(request).toHaveCount(0);
    await page.locator(`[data-sidebar-virtual-row="${source}"] button`).first().click();
    await expect(request).toBeVisible();

    phase('denying only the current request');
    await denyRead(turnId);
    const failedGroup = feed.getByRole('button', { name: 'Execute garcon-script', exact: true });
    await expect(failedGroup).toBeVisible();
    await failedGroup.click();
    const outcome = page.locator('[data-garcon-script-result="error"]');
    await expect(outcome).toContainText('USER_DENIED');
    await expect.poll(async () => (await readPolicy()).approval).toBeNull();

    phase('granting and reusing the exact session approval');
    const liveRegion = page.locator('[data-chat-feed-announcement-sequence]');
    await expect(liveRegion).toHaveAttribute('aria-live', 'polite');
    await expect(liveRegion).toContainText('Synthetic denial acknowledged.');
    const announced = await liveRegion.evaluateHandle((live) => {
      const texts: string[] = [];
      new MutationObserver(() => texts.push(live.textContent ?? '')).observe(live, { childList: true, subtree: true });
      return texts;
    });
    const approvalAnnouncements = () => announced.evaluate(texts => texts.join('\n').split('Script approval required').length - 1);
    const grantedTurn = await requestRead('Synthetic session grant');
    const allowSession = feed.getByRole('button', { name: 'Allow for this session', exact: true });
    await expect(allowSession).toBeEnabled();
    await expect.poll(approvalAnnouncements).toBe(1);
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
    const okGroup = feed.getByRole('button', { name: 'Execute garcon-script', exact: true }).last();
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
    await denyRead(retryTurn);
    await expect(liveRegion).toContainText('Synthetic denial acknowledged.');
    expect(await approvalAnnouncements()).toBe(2);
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
    await setExecutorScriptRules(integration, { read_chats: 'ask' });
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

test('the composer Script picker saves from the keyboard and follows the overflow across resizes', async () => {
  await withChromiumFixture('script-picker-composer', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const chatId = integration.newChatId();
    await seedChat(integration, chatId, 'Synthetic picker context');
    const before = await chatPolicy(integration, chatId);
    const writes = policyWrites(page);
    await page.setViewportSize({ width: 1680, height: 900 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const trigger = pickerTrigger(page);
    await expect(trigger).toBeEnabled();
    await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Use executor settings');

    phase('opening and dismissing the picker with the keyboard');
    await trigger.focus();
    await page.keyboard.press('Enter');
    await expect(pickerSurface(page).getByRole('heading', { name: 'Script permissions', exact: true })).toBeVisible();
    await expect(page.locator('[data-script-permission-choice]')).toHaveCount(6);
    await expect(scriptChoice(page, 'executor')).toHaveAttribute('aria-pressed', 'true');
    await page.keyboard.press('Escape');
    await expect(pickerSurface(page)).toHaveCount(0);
    await expect(trigger).toBeFocused();
    expect(writes).toEqual([]);

    phase('saving Off with the keyboard');
    await trigger.press('Enter');
    await scriptChoice(page, 'off').focus();
    await page.keyboard.press('Enter');
    await expect(trigger).toBeEnabled();
    await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Off');
    const focusReturnedAfterSave = await trigger.evaluate((node) => node === document.activeElement);
    expect(writes).toEqual([{ ...policyRequestIdentity(before), chatScriptPermissions: 'off' }]);

    phase('folding the narrowed picker into the composer overflow');
    const bottomBar = page.locator('[data-composer]:visible [data-slot="composer-bottom-bar"]');
    await bottomBar.evaluate((bar) => { bar.style.width = '136px'; });
    await expect(trigger).toBeHidden();
    const overflow = settingsOverflow(page);
    await expect(overflow).toHaveAccessibleName('More model settings: Script permissions: Off');
    await overflow.focus();
    await page.keyboard.press('Enter');
    const entry = overflowEntry(page);
    await expect(entry).toBeEnabled();
    await expect(entry).toContainText('Off');
    await entry.hover();
    const surface = page.getByRole('menu', { name: 'Script permissions', exact: true });
    await expect(surface).toBeVisible();
    await expect(scriptChoice(page, 'off')).toHaveAttribute('aria-checked', 'true');
    await page.keyboard.press('Escape');
    await expect(entry).toBeFocused();
    await page.keyboard.press('ArrowRight');
    await expect(surface).toBeVisible();
    const narrowed = await chatPolicy(integration, chatId);
    writes.length = 0;
    await scriptChoice(page, 'standard').focus();
    await page.keyboard.press('Enter');
    await expect(surface).toHaveCount(0);
    await expect(overflow).toBeFocused();
    await expect(overflow).toHaveAccessibleName('More model settings: Script permissions: Standard');
    expect(writes).toEqual([{
      ...policyRequestIdentity(narrowed), chatScriptPermissions: 'standard',
    }]);

    phase('promoting the picker and resizing the chat to a phone');
    await bottomBar.evaluate((bar) => { bar.style.width = ''; });
    await expect(trigger).toBeVisible();
    await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Standard');
    await page.setViewportSize({ width: 390, height: 844 });
    await settleLayout(page);
    await expectPickerSelection(page, 'Standard');
    const phone = await openPicker(page);
    await expect(phone).toHaveAttribute('data-slot', 'chat-script-picker-dialog');
    const latest = await chatPolicy(integration, chatId);
    writes.length = 0;
    await scriptChoice(page, 'executor').focus();
    await page.keyboard.press('Enter');
    await expect(phone).toHaveCount(0);
    expect(await page.evaluate(() => document.activeElement?.closest('[data-composer]') !== null)).toBe(true);
    await expectPickerSelection(page, 'Use executor settings');
    expect(writes).toEqual([{ ...policyRequestIdentity(latest), chatScriptPermissions: 'executor' }]);
    await page.setViewportSize({ width: 1680, height: 900 });
    await settleLayout(page);
    await expectPickerSelection(page, 'Use executor settings');
    assertNoBrowserErrors();
    expect(focusReturnedAfterSave, 'focus returns to the inline picker trigger after a save').toBe(true);
  }, undefined, { executionBackend: 'local' });
}, 120_000);

test('the Custom Script editor applies rules within the limits and cancelling keeps the saved choice', async () => {
  await withChromiumFixture('script-picker-custom', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    await setExecutorScriptRules(integration, { run_child_chats: 'ask', delete_child_chat: 'deny' });
    const chatId = integration.newChatId();
    await seedChat(integration, chatId, 'Synthetic custom picker context');
    const before = await chatPolicy(integration, chatId);
    const writes = policyWrites(page);
    await page.setViewportSize({ width: 1680, height: 900 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const trigger = pickerTrigger(page);
    await expect(trigger).toBeEnabled();
    await trigger.click();
    await scriptChoice(page, 'read-only').click();
    await expect(trigger).toBeEnabled();
    await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Read-only');
    const readOnly = 'read-only';
    expect(writes).toEqual([{ ...policyRequestIdentity(before), chatScriptPermissions: readOnly }]);

    phase('showing the limits of each rule');
    const editor = page.getByRole('dialog', { name: 'Custom Script permissions', exact: true });
    await trigger.click();
    await scriptChoice(page, 'custom').click();
    const startChild = editor.getByRole('combobox', { name: 'Start, resume and stop child chats', exact: true });
    await expect(startChild).toHaveValue('deny');
    await expect(editor.locator('[data-script-limit="run_child_chats"]')).toHaveText('Limit: Ask');
    await expect(editor.locator('[data-script-limit="delete_child_chat"]')).toHaveText('Limit: Deny');
    await expect(editor.getByText('Ask requires someone to answer. Deny blocks the operation. Allow skips approval for prompt and script changes only when the agent runs tools in Bypass Permissions.', { exact: true })).toBeVisible();
    await expect(editor.getByText("Unless Script is Off, a chat can always save its own state, add notes to itself and read its children's results.", { exact: true })).toBeVisible();
    await expect(editor.getByText('Unattended turns may have stricter limits.', { exact: false })).toHaveCount(0);
    for (const option of ['allow', 'ask', 'deny']) {
      await expect(editor.locator(`select option[value="${option}"]`)).toHaveCount(SCRIPT_PERMISSION_KEYS.length);
    }
    await startChild.selectOption('allow');
    await expect(editor.locator('[data-script-effective="run_child_chats"]')).toHaveText('Effective: Ask');
    await editor.getByRole('combobox', { name: 'Delete child chats', exact: true }).selectOption('allow');
    await expect(editor.locator('[data-script-effective="delete_child_chat"]')).toHaveText('Effective: Deny');

    phase('cancelling without a save');
    await editor.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(editor).toHaveCount(0);
    await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Read-only');
    expect(writes).toHaveLength(1);

    phase('applying a rule inside the limits');
    const narrowed = await chatPolicy(integration, chatId);
    await trigger.click();
    await scriptChoice(page, 'custom').click();
    await startChild.selectOption('ask');
    await editor.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(editor).toHaveCount(0);
    await expect(trigger).toBeEnabled();
    await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Custom');
    const applied = { rules: { ...scriptPreset('read-only'), run_child_chats: 'ask' } };
    expect(writes).toEqual([
      { ...policyRequestIdentity(before), chatScriptPermissions: readOnly },
      { ...policyRequestIdentity(narrowed), chatScriptPermissions: applied },
    ]);
    const saved = await chatPolicy(integration, chatId);
    expect(saved.chatScriptPermissions).toEqual(applied);
    expect(saved.effective.rules.run_child_chats.value).toBe('ask');
    expect(saved.effective.rules.delete_child_chat.value).toBe('deny');

    phase('returning to the executor rules');
    await trigger.click();
    await scriptChoice(page, 'executor').click();
    await expect(trigger).toBeEnabled();
    await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Use executor settings');
    const followed = await chatPolicy(integration, chatId);
    expect(followed.chatScriptPermissions).toEqual('executor');
    expect(followed.effective).toEqual(followed.ceiling);
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'local' });
}, 120_000);

test('a late picker save reply cannot cross a rapid chat switch', async () => {
  await withChromiumFixture('script-picker-rapid-switch', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const first = integration.newChatId();
    const second = integration.newChatId();
    for (const chatId of [first, second]) await seedChat(integration, chatId, 'Synthetic switch context');
    await page.setViewportSize({ width: 1680, height: 900 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${first}`);
    const committed = Promise.withResolvers<void>();
    const release = Promise.withResolvers<void>();
    const delivered = Promise.withResolvers<void>();
    let held = false;
    await page.route((url) => url.pathname === chatPolicyPath, async (route) => {
      if (route.request().method() !== 'PUT' || held) return route.continue();
      held = true;
      const response = await route.fetch();
      committed.resolve();
      await release.promise;
      await route.fulfill({ response }).catch(() => undefined);
      delivered.resolve();
    });
    try {
      const trigger = pickerTrigger(page);
      const selectChat = (chatId: string) =>
        page.locator(`[data-sidebar-virtual-row="${chatId}"] button`).first().click();
      await expect(trigger).toBeEnabled();
      await trigger.click();
      await scriptChoice(page, 'off').click();
      await withTimeout(committed.promise, 20_000, () => 'The held save never reached the server');
      await expect(trigger).toBeDisabled();

      phase('saving another chat while the first reply is held');
      await selectChat(second);
      await expect(trigger).toBeEnabled();
      await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Use executor settings');
      await trigger.click();
      await scriptChoice(page, 'standard').click();
      await expect(trigger).toBeEnabled();
      await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Standard');
      for (const chatId of [first, second, first, second]) await selectChat(chatId);
      await expect(trigger).toBeEnabled();

      phase('releasing the stale reply of the first chat');
      release.resolve();
      await withTimeout(delivered.promise, 20_000, () => 'The held reply never settled');
      await page.unrouteAll({ behavior: 'wait' });
      await settleLayout(page);
      await expect(trigger).toBeEnabled();
      await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Standard');
      expect((await chatPolicy(integration, first)).chatScriptPermissions).toEqual('off');
      expect((await chatPolicy(integration, second)).chatScriptPermissions)
        .toEqual('standard');

      phase('returning to the chat whose reply was held');
      await selectChat(first);
      await expect(trigger).toBeEnabled();
      await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Off');
      assertNoBrowserErrors();
    } finally {
      release.resolve();
    }
  }, undefined, { executionBackend: 'local' });
}, 120_000);

test('a picker save held across an executor rule change is refused and succeeds on retry', async () => {
  await withChromiumFixture('script-picker-delayed-save', async ({ page, integration, withExpectedConsoleErrors, assertNoBrowserErrors }, phase) => {
    const chatId = integration.newChatId();
    await seedChat(integration, chatId, 'Synthetic delayed save context');
    await page.setViewportSize({ width: 1680, height: 900 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const trigger = pickerTrigger(page);
    await expect(trigger).toBeEnabled();

    phase('holding the save before the controller while executor rules change');
    const held = Promise.withResolvers<void>();
    const release = Promise.withResolvers<void>();
    let pending = true;
    await page.route((url) => url.pathname === chatPolicyPath, async (route) => {
      if (route.request().method() !== 'PUT' || !pending) return route.continue();
      pending = false;
      held.resolve();
      await release.promise;
      await route.continue().catch(() => undefined);
    });
    await trigger.click();
    await scriptChoice(page, 'off').click();
    await withTimeout(held.promise, 20_000, () => 'The picker save never left the page');
    await setExecutorScriptRules(integration, { send_message: 'deny' });
    await withExpectedConsoleErrors([/Failed to load resource: the server responded with a status of 409 .*/], async () => {
      const refused = policyResponse(page);
      release.resolve();
      expect((await refused).status()).toBe(409);
      await expect(page.getByRole('alert').first()).toBeVisible();
    });
    await page.unrouteAll({ behavior: 'wait' });
    await expect(trigger).toBeEnabled();
    await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Use executor settings');
    expect((await chatPolicy(integration, chatId)).chatScriptPermissions).toEqual('executor');

    phase('retrying with the refreshed revision');
    const accepted = policyResponse(page);
    await trigger.click();
    await scriptChoice(page, 'off').click();
    expect((await accepted).status()).toBe(200);
    await expect(trigger).toBeEnabled();
    await expect(trigger).toHaveAttribute('aria-label', 'Script permissions: Off');
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'local' });
}, 120_000);

test('saved old-form Script rules open as Off with scope kept and a preset stores its name', async () => {
  await withChromiumFixture('script-permissions-old-rules', async ({ page, integration, assertNoBrowserErrors }) => {
    const workspace = () => integration.client.get<WorkspaceScriptPolicySnapshot>('/api/v1/script-permissions/workspace');
    const initial = await workspace();
    expect(initial.localScript).toEqual({ scope: 'direct', limit: 'off' });
    expect(initial.initialScript.limit).toBe('off');
    await page.setViewportSize({ width: 1280, height: 900 });
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('tab', { name: 'Executors', exact: true }).click();
    await expect(settings.getByText('Script rules · Off').first()).toBeVisible();
    await settings.getByRole('button', { name: 'Permissions for Local', exact: true }).click();
    const form = settings.locator('form').filter({ has: page.getByRole('heading', { name: 'Script rules' }) });
    await expect(form).toBeVisible();
    const script = form.locator('section').filter({ hasText: 'Script rules' });
    const presetSelect = script.getByLabel('Preset');
    await expect(presetSelect).toHaveValue('off');
    await expect(script.getByRole('radio', { name: /^Direct access/ })).toBeChecked();
    await expect(script.getByRole('heading', { name: 'Child chats', level: 5 })).toBeVisible();
    await presetSelect.selectOption('standard');
    await expect(script.getByRole('combobox', { name: 'Start, resume and stop child chats', exact: true })).toHaveValue('ask');
    const [savedResponse] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === '/api/v1/script-permissions/workspace'),
      settings.locator('button[type="submit"][form]').filter({ hasText: /^Save$/ }).click(),
    ]);
    expect(savedResponse.ok()).toBe(true);
    expect(savedResponse.request().postDataJSON()).toMatchObject({
      localScript: { scope: 'direct', limit: 'standard' },
    });
    const after = await workspace();
    expect(after.localScript).toEqual({ scope: 'direct', limit: 'standard' });
    expect(after.initialScript.limit).toBe('off');
    assertNoBrowserErrors();
  }, undefined, {
    executionBackend: 'local',
    prepareControllerWorkspace: async ({ workspace }) => {
      await seedCurrentWorkspace(workspace);
      await writeFile(join(workspace, 'project-settings.json'), JSON.stringify({
        scriptPermissions: {
          localScript: { scope: 'direct', rules: { chat_id: 'allow', start_chat: 'allow', delete_chat: 'allow' } },
          initialScript: { scope: 'this-executor', rules: { chat_id: 'allow' } },
          initialCli: { rules: cliPreset('off'), scope: 'this-executor' },
        },
      }));
    },
  });
}, 120_000);

test('settings search opens Local Script rules on the matching rule', async () => {
  await withChromiumFixture('script-settings-search-rule', async ({ page, integration, assertNoBrowserErrors }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('tab', { name: 'Executors', exact: true }).click();
    const input = settings.getByRole('searchbox', { name: 'Search settings' });
    await input.fill('Delete child chats');
    await settings.getByRole('button', { name: 'Delete child chats Executors', exact: true }).click();
    const select = settings.getByRole('combobox', { name: 'Delete child chats', exact: true });
    await expect(select).toBeVisible();
    await expect(select).toBeFocused();
    await expect(select).toHaveValue('allow');
    await expect(settings.getByRole('heading', { name: 'Tickets', level: 5 })).toBeVisible();
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'local' });
}, 120_000);

test('the approval card shows a 60 KiB message to sixteen chats with different permissions', async () => {
  const claude = await startScriptedClaudeTestEnvironment();
  try {
    await withChromiumFixture('script-broader-chat', async ({ page, integration }) => {
      const { client, directAgents, executionDirs } = integration;
      const caller = integration.newChatId();
      const target = integration.newChatId();
      const run = directScriptRunner(integration, caller, 'review');
      claude.model.scriptTurn([claudeText('Ready')]);
      const turn = await client.startChat(liveClaudeStartRequest({
        chatId: target, projectPath: executionDirs.project, command: 'Prepare review', permissionMode: 'bypassPermissions',
      }));
      await client.waitForTurnTerminal(target, turn.turnId);
      const recipients = [target];
      while (recipients.length < 16) {
        const chatId = integration.newChatId();
        const opened = await client.startDirectChat({
          chatId, content: 'Prepare feedback', agent: directAgents.openAi, projectPath: executionDirs.project,
        });
        await client.waitForTurnTerminal(chatId, opened.turnId);
        recipients.push(chatId);
      }
      await run('return chat_id()');
      await page.goto(`${integration.garcon.baseUrl}/chat/${caller}`);
      const feed = page.locator('[data-chat-feed-content]');
      const message = '界'.repeat(20480);
      const received = claude.model.scriptHeldTurn([claudeText('Reviewed')]);
      const source = `return send_message(recipients=${JSON.stringify(recipients)}, body="界" * 20480)`;
      const result = await run(source, async () => {
        await expect(feed.getByText('Script approval required', { exact: true })).toBeVisible();
        for (const text of [...recipients, 'claude', 'default', 'bypassPermissions', 'later messages', message]) {
          await expect(feed).toContainText(text);
        }
        await feed.getByRole('button', { name: 'Allow for this session', exact: true }).click();
      });
      expect(result.status).toBe('ok');
      const request = await withTimeout(received.requested, 30_000, () => 'Missing approved message');
      received.release();
      expect(request.lastUserText).toBe(`<garcon-message from="${caller}">\n${message}\n</garcon-message>`);
      const snapshot = await client.get<ChatScriptPolicySnapshot>(chatPolicyUrl(caller));
      expect(snapshot.sessionGrants).toHaveLength(1);
      const preview = snapshot.sessionGrants[0]!.operation.details.at(-1)!;
      expect(preview.startsWith('界')).toBe(true);
      expect(preview).toContain('preview truncated');
      expect(Buffer.byteLength(preview)).toBeLessThanOrEqual(3000);
    }, undefined, {
      serverEnvironment: claude.serverEnvironment,
      prepareControllerWorkspace: prepareScriptWorkspace({ send_message: 'allow' }),
    });
  } finally {
    claude.dispose();
  }
}, 180_000);
