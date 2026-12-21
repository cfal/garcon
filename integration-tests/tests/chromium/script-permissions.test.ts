import { test } from 'bun:test';
import { join } from 'node:path';
import { expect } from 'playwright/test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { workspacePolicyRequest } from '../../support/garcon-script.js';
import { LedgerFixture } from '../../support/ledger-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { startOpenAiAndObserveStartupPreferences } from '../../support/startup-preferences-barrier.js';
import type { ChatScriptPolicySnapshot, WorkspaceScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { AssistantMessage, parseGarconScriptResultContent } from '../../../contract/chat-types.js';

const workspacePolicyPath = '/api/v1/script-permissions/workspace';
const chatPolicyPath = '/api/v1/chats/script-permissions';
const chatPolicyUrl = (chatId: string) => `${chatPolicyPath}?${new URLSearchParams({ chatId })}`;

test('script permissions preview without saving and persist only on their owning chat', async () => {
  await withChromiumFixture('script-permissions', async ({ page, integration, assertNoBrowserErrors, withExpectedConsoleErrors }, phase) => {
    const { client } = integration;
    const ids = [integration.newChatId(), integration.newChatId()];
    for (const chatId of ids) {
      const turn = await startOpenAiAndObserveStartupPreferences(integration, {
        chatId,
        content: 'Synthetic permission settings conversation',
        projectPath: integration.executionDirs.project,
        agent: integration.directAgents.openAi,
      });
      await client.waitForTurnTerminal(chatId, turn.turnId);
    }

    await page.setViewportSize({ width: 1680, height: 900 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${ids[0]}`);
    const toolbar = page.locator('[data-composer-toolbar]:visible');
    const script = toolbar.locator('button[data-composer-control="script-permission"]');
    const more = toolbar.locator('[data-composer-overflow="settings"]');
    const dialog = page.getByRole('dialog', { name: 'Script permissions', exact: true });
    const mode = dialog.getByRole('combobox', { name: 'Mode', exact: true });
    const save = dialog.getByRole('button', { name: 'Save', exact: true });

    await expect(toolbar.getByRole('button', { name: 'Send message', exact: true })).toBeVisible();
    await expect(script).toHaveCount(0);
    const snapshot = await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath);
    expect(snapshot.masterEnabled).toBe(true);
    expect(snapshot.scriptPolicyConfigured).toBe(false);
    expect(snapshot.scriptsEnabled).toBe(false);
    const enabled = await client.put<WorkspaceScriptPolicySnapshot>(workspacePolicyPath, {
      ...workspacePolicyRequest(snapshot), scriptsEnabled: true,
    });
    expect(enabled).toMatchObject({ scriptPolicyConfigured: true, scriptsEnabled: true });

    phase('matching the default permission button with a monochrome script icon');
    await expect(script).toHaveAccessibleName('Script permissions: Global');
    const shield = toolbar.locator('button[data-composer-control="permission"]');
    const tone = await shield.evaluate(element => {
      const style = getComputedStyle(element);
      return { background: style.backgroundColor, border: style.borderColor, foreground: style.color };
    });
    await expect(script).toHaveCSS('background-color', tone.background);
    await expect(script).toHaveCSS('border-color', tone.border);
    await expect(script.locator('svg')).toHaveCSS('fill', tone.foreground);

    phase('previewing presets with keyboard dismissal');
    await script.press('Enter');
    await expect(mode).toHaveValue('global');
    await expect(dialog.getByRole('combobox')).toHaveCount(1);
    await mode.selectOption('custom');
    await expect(dialog.getByRole('combobox')).toHaveCount(1);
    await dialog.getByText('This chat (3)', { exact: true }).click();
    const thisChat = dialog.getByRole('group', { name: "Get this chat's ID", exact: true });
    await expect(thisChat.getByRole('radio', { name: 'Global (Allow)', exact: true })).toBeChecked();
    await expect(thisChat.getByRole('radio', { name: 'Ask', exact: true })).toHaveCount(0);
    await thisChat.getByRole('radio', { name: 'Deny', exact: true }).check();
    await expect(thisChat.getByRole('radio', { name: 'Deny', exact: true })).toBeChecked();
    await mode.selectOption('off');
    await expect(dialog.getByRole('combobox')).toHaveCount(1);
    await expect(dialog.getByRole('radio')).toHaveCount(0);
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).press('Escape');
    await expect(dialog).toHaveCount(0);
    await expect(script).toBeFocused();
    await expect(script).toHaveAccessibleName('Script permissions: Global');
    const savedPermissions = async (chatId: string) =>
      (await client.get<ChatScriptPolicySnapshot>(chatPolicyUrl(chatId))).scriptPermissions;
    expect(await savedPermissions(ids[0])).toEqual({ mode: 'global' });

    phase('saving only the owning chat');
    await script.click();
    await mode.selectOption('off');
    const saveRoute = `**${chatPolicyPath}`;
    let failedSave = false;
    await page.route(saveRoute, async (route) => {
      if (route.request().method() !== 'PUT' || failedSave) return route.fallback();
      failedSave = true;
      await route.fulfill({
        status: 503,
        json: { success: false, error: 'Synthetic save failure', errorCode: 'SAVE_FAILED', retryable: true },
      });
    });
    await withExpectedConsoleErrors(['Failed to load resource: the server responded with a status of 503 (Service Unavailable)'], async () => {
      await save.click();
      await expect(dialog.getByRole('alert')).toContainText('Synthetic save failure');
    });
    await page.unroute(saveRoute);
    await expect(mode).toHaveValue('off');
    await expect(script).toHaveAttribute('aria-label', 'Script permissions: Global');
    expect(await savedPermissions(ids[0])).toEqual({ mode: 'global' });
    await save.click();
    await expect(dialog).toHaveCount(0);
    await expect(script).toHaveAccessibleName('Script permissions: Off');
    expect(await savedPermissions(ids[0])).toEqual({ mode: 'off' });
    expect(await savedPermissions(ids[1])).toEqual({ mode: 'global' });
    const editor = page.getByPlaceholder('Reply...', { exact: true });
    const originalEditor = await editor.elementHandle();
    await editor.fill('Synthetic unsent draft');
    const toolbarTop = (await toolbar.boundingBox())!.y;
    await page.locator(`[data-sidebar-virtual-row="${ids[1]}"] button`).first().click();
    await page.waitForURL(`**/chat/${ids[1]}`);
    await expect(script).toHaveAccessibleName('Script permissions: Global');
    await script.click();
    await mode.selectOption('custom');
    await page.goBack();
    await page.waitForURL(`**/chat/${ids[0]}`);
    await expect(dialog).toHaveCount(0);
    await expect(script).toHaveAccessibleName('Script permissions: Off');
    for (const id of [ids[1], ids[0], ids[1], ids[0]]) {
      await page.locator(`[data-sidebar-virtual-row="${id}"] button`).first().click();
      await page.waitForURL(`**/chat/${id}`);
      await expect(editor).toHaveValue(id === ids[0] ? 'Synthetic unsent draft' : '');
      expect(await editor.evaluate((element, original) => element === original, originalEditor)).toBe(true);
      expect((await toolbar.boundingBox())!.y).toBeCloseTo(toolbarTop, 0);
    }

    phase('reloading at narrow width');
    await page.setViewportSize({ width: 390, height: 740 });
    await page.reload();
    await expect.poll(async () => (await script.isVisible()) || (await more.isVisible())).toBe(true);
    if (await script.isVisible()) {
      await script.click();
    } else {
      await more.click();
      await page.getByRole('menuitem', { name: 'Script permissions: Off', exact: true }).click();
    }
    await expect(mode).toHaveValue('off');
    await expect.poll(() => dialog.evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
    await expect.poll(() => toolbar.evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
    assertNoBrowserErrors();
  });
}, 120_000);

test('first script setup migrates legacy categories while keeping legacy approvals reachable with Python off', async () => {
  await withChromiumFixture('legacy-approval', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const { client, directAgents, executionDirs, fakeProviders } = integration;
    const chatId = integration.newChatId();
    const started = await startOpenAiAndObserveStartupPreferences(integration, {
      chatId, content: 'Synthetic command migration', projectPath: executionDirs.project, agent: directAgents.openAi,
    });
    await client.waitForTurnTerminal(chatId, started.turnId);
    const before = await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath);
    expect(before).toMatchObject({
      scriptPolicyConfigured: false,
      scriptsEnabled: false,
      localScriptLimits: { allowWorkspaceReads: false },
    });
    await page.setViewportSize({ width: 1680, height: 900 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('tab', { name: 'General', exact: true }).click();
    const general = settings.getByRole('tabpanel', { name: 'General', exact: true });
    await expect(general.getByText('Script defaults', { exact: true })).toHaveCount(0);
    await expect(general.locator('#schedule-enabled')).toHaveCount(0);

    phase('showing first setup and transitional controls under Permissions');
    await settings.getByRole('tab', { name: 'Permissions', exact: true }).click();
    const permissions = settings.getByRole('tabpanel', { name: 'Permissions', exact: true });
    const master = permissions.getByRole('switch', { name: 'Allow agent commands', exact: true });
    const scripts = permissions.getByRole('switch', { name: 'Allow garcon-script', exact: true });
    await expect(master).toBeChecked();
    await expect(scripts).not.toBeChecked();
    const categories = permissions.getByRole('group', { name: 'Agent command categories', exact: true });
    await expect(categories).toBeVisible();
    await expect(categories.getByRole('switch')).toHaveCount(6);
    const legacySchedule = categories.getByRole('switch', { name: 'Enable scheduling', exact: true });
    await expect(legacySchedule).toBeChecked();

    phase('cancelling the first-apply warning without changing configuration');
    await scripts.click();
    const scriptWarning = permissions.getByText(
      'Enabling scripts completes script setup and permanently replaces the legacy agent command category switches, even when scripts stay off.',
      { exact: true },
    );
    await expect(scriptWarning).toBeVisible();
    await expect(scripts).not.toBeChecked();
    await permissions.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(scriptWarning).toHaveCount(0);
    await expect(scripts).not.toBeChecked();
    await expect(scripts).toBeFocused();
    expect((await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath)).policyRevision).toBe(before.policyRevision);

    phase('completing setup through Local workspace reads with scripts off');
    const localReads = permissions.getByRole('switch', { name: 'Script workspace reads for Local', exact: true });
    await expect(localReads).not.toBeChecked();
    await localReads.click();
    const localConfirm = permissions.getByRole('group', { name: 'Confirm Local workspace reads change', exact: true });
    await expect(localConfirm).toBeVisible();
    await expect(localConfirm).toContainText(
      'Changing Local workspace reads completes script setup and permanently replaces the legacy agent command category switches, even when scripts stay off.',
    );
    await expect(localConfirm).toContainText(
      'Allows agent scripts on Local to read workspace chats and, when rules allow, manage chats, add rows to other chats and change schedules. This can disclose other chats to the worker account and its model provider.',
    );
    await localConfirm.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(localConfirm).toHaveCount(0);
    await expect(localReads).not.toBeChecked();
    expect((await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath)).scriptPolicyConfigured).toBe(false);
    await localReads.click();
    await expect(localConfirm).toBeVisible();
    const [configured] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === workspacePolicyPath),
      localConfirm.getByRole('button', { name: 'Confirm and apply', exact: true }).click(),
    ]);
    expect(configured.status()).toBe(200);
    expect(configured.request().postDataJSON()).toEqual({
      policyRevision: before.policyRevision,
      scriptsEnabled: false,
      scriptDefaults: before.scriptDefaults,
      localScriptLimits: { allowWorkspaceReads: true },
      cliDefaults: before.cliDefaults,
      configureScriptPolicy: true,
    });
    await expect(localConfirm).toHaveCount(0);
    await expect(localReads).toBeChecked();
    await expect(categories).toHaveCount(0);
    await expect(scripts).not.toBeChecked();
    const policy = await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath);
    expect(policy).toMatchObject({
      scriptPolicyConfigured: true,
      scriptsEnabled: false,
      localScriptLimits: { allowWorkspaceReads: true },
    });
    expect(policy.scriptDefaults).toEqual(before.scriptDefaults);
    expect(policy.policyRevision).not.toBe(before.policyRevision);
    await page.keyboard.press('Escape');
    await expect(settings).toHaveCount(0);
    await expect(page.locator('[data-composer-control="script-permission"]:visible')).toBeVisible();

    phase('waiting for the legacy schedule approval');
    const prompt = 'Synthetic legacy request';
    const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
    const turn = await client.runDirectChat({ chatId, content: prompt, agent: directAgents.openAi });
    if (!turn.turnId) throw new Error('Expected the legacy request turn');
    await held.received;
    expect(held.releaseText('<garcon-schedule in="60m">Synthetic future prompt.</garcon-schedule>')).toBe(true);
    await expect.poll(() => client.get<ChatScriptPolicySnapshot>(chatPolicyUrl(chatId))).toMatchObject({
      effective: { schedule: { value: 'ask' } },
      approval: { operation: { summary: 'Schedule a prompt in this chat' } },
    });

    phase('denying the legacy schedule directly from the visible non-owner chat');
    const panel = page.locator(`[data-conversation-panel-chat-id="${chatId}"]`);
    const feed = panel.locator('[data-chat-feed-content]');
    const deny = feed.getByRole('button', { name: 'Deny', exact: true });
    await expect(deny).toBeVisible();
    await expect(deny).toBeEnabled();
    await expect(panel).not.toHaveAttribute('data-conversation-panel-command-owner', 'true');
    await expect(page.getByRole('button', { name: 'More actions', exact: true })).toBeFocused();
    const originalPanel = await panel.elementHandle();
    const [decision] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'POST'
        && new URL(response.url()).pathname === `${chatPolicyPath}/decision`),
      deny.click(),
    ]);
    expect(decision.status()).toBe(200);
    expect(decision.request().postDataJSON()).toMatchObject({ chatId, decision: 'deny' });
    expect(await panel.evaluate((element, original) => element === original, originalPanel)).toBe(true);
    await expect(deny).toHaveCount(0);
    await expect.poll(async () => (await client.get<ChatScriptPolicySnapshot>(chatPolicyUrl(chatId))).approval).toBeNull();
    await client.waitForTurnTerminal(chatId, turn.turnId);
    expect((await client.getScheduledPrompts()).prompts).toHaveLength(0);
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'local' });
}, 120_000);

test('a live script approval stays in its chat feed and a revoked session grant prompts again', async () => {
  await withChromiumFixture('script-approval-feed', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const { client, directAgents, executionDirs, fakeProviders } = integration;
    const policyPath = '/api/v1/script-permissions/workspace';
    const snapshot = await client.get<WorkspaceScriptPolicySnapshot>(policyPath);
    expect(snapshot.masterEnabled).toBe(true);
    expect(snapshot.scriptPolicyConfigured).toBe(false);
    await client.put(policyPath, {
      ...workspacePolicyRequest(snapshot),
      scriptsEnabled: true,
      scriptDefaults: { ...snapshot.scriptDefaults, read_chat: 'ask' },
      localScriptLimits: { allowWorkspaceReads: true },
    });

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
    const { sessionGrants, scriptPermissions } = await readPolicy();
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
    await page.locator('[data-composer-toolbar]:visible [data-composer-control="script-permission"]').click();
    const dialog = page.getByRole('dialog', { name: 'Script permissions', exact: true });
    const grantRow = dialog.getByRole('listitem').filter({ hasText: grant.operation.summary });
    for (const text of grant.operation.details) await expect(grantRow).toContainText(text);
    const [revoked] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'POST'
        && new URL(response.url()).pathname === `${chatPolicyPath}/revoke`),
      grantRow.getByRole('button', { name: 'Revoke', exact: true }).click(),
    ]);
    expect(revoked.ok()).toBe(true);
    expect(revoked.request().postDataJSON()).toEqual({ chatId: source, grantId: grant.grantId });
    await expect(grantRow).toHaveCount(0);
    expect(await readPolicy()).toMatchObject({ sessionGrants: [], scriptPermissions });
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(dialog).toHaveCount(0);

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
    const snapshot = await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath);
    expect(snapshot.masterEnabled).toBe(true);
    expect(snapshot.scriptPolicyConfigured).toBe(false);
    await client.put(workspacePolicyPath, {
      ...workspacePolicyRequest(snapshot),
      scriptsEnabled: true,
      scriptDefaults: { ...snapshot.scriptDefaults, read_chat: 'ask' },
      localScriptLimits: { allowWorkspaceReads: true },
    });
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

test('workspace permission profiles create, apply and keep applied copies independent', async () => {
  await withChromiumFixture('permission-profiles', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const { client } = integration;
    const before = await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath);
    expect(before).toMatchObject({ scriptPolicyConfigured: false, scriptsEnabled: false, profiles: [] });
    expect(before.builtInProfiles.map(({ id }) => id)).toEqual(['read-only', 'user', 'delegator', 'admin']);
    const readOnly = before.builtInProfiles.find(({ id }) => id === 'read-only');
    if (!readOnly) throw new Error('Missing Read-only built-in profile');

    await page.setViewportSize({ width: 1680, height: 900 });
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('tab', { name: 'Permissions', exact: true }).click();
    const permissions = settings.getByRole('tabpanel', { name: 'Permissions', exact: true });
    const master = permissions.getByRole('switch', { name: 'Allow agent commands', exact: true });
    await expect(master).toBeVisible();
    await expect(master).toBeChecked();
    const profiles = permissions.getByRole('group', { name: 'Profiles', exact: true });
    const readOnlyButton = profiles.getByRole('button', { name: 'Read-only', exact: true });
    await expect(readOnlyButton).toBeVisible();

    phase('previewing a built-in profile and cancelling the explicit apply');
    const userButton = profiles.getByRole('button', { name: 'User', exact: true });
    await userButton.focus();
    await page.keyboard.press('Enter');
    await expect(permissions.getByRole('heading', { name: 'User', exact: true })).toBeVisible();
    await readOnlyButton.focus();
    await page.keyboard.press('Enter');
    await expect(permissions.getByRole('heading', { name: 'Read-only', exact: true })).toBeVisible();
    await expect(permissions.locator('[data-profile-rule="list_chats"]')).toContainText('List chats');
    await permissions.getByRole('button', { name: 'Set as workspace default', exact: true }).click();
    let dialog = page.getByRole('dialog', { name: 'Set workspace default', exact: true });
    await expect(dialog).toBeVisible();
    await expect(dialog).toContainText('Use Read-only as the workspace default for script permissions.');
    await expect(dialog).toContainText(
      'Applying this profile completes script setup and permanently replaces the legacy agent command category switches, even when scripts stay off.',
    );
    await expect(dialog.getByRole('heading', { name: 'Additions', exact: true })).toBeVisible();
    await expect(dialog.getByRole('heading', { name: 'Restrictions', exact: true })).toBeVisible();
    await expect(dialog).toContainText('Read chat moves from Deny to Ask');
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(dialog).toHaveCount(0);
    expect(await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath)).toMatchObject({
      policyRevision: before.policyRevision,
      scriptPolicyConfigured: false,
      scriptDefaults: before.scriptDefaults,
    });

    phase('applying the profile with an explicit save');
    await permissions.getByRole('button', { name: 'Set as workspace default', exact: true }).click();
    dialog = page.getByRole('dialog', { name: 'Set workspace default', exact: true });
    const [applied] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === workspacePolicyPath),
      dialog.getByRole('button', { name: 'Save workspace default', exact: true }).click(),
    ]);
    expect(applied.status()).toBe(200);
    expect(applied.request().postDataJSON()).toEqual({
      policyRevision: before.policyRevision,
      scriptsEnabled: before.scriptsEnabled,
      scriptDefaults: readOnly.rules,
      localScriptLimits: before.localScriptLimits,
      cliDefaults: before.cliDefaults,
      configureScriptPolicy: true,
    });
    await expect(dialog).toHaveCount(0);
    const afterApply = await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath);
    expect(afterApply).toMatchObject({ scriptPolicyConfigured: true, scriptsEnabled: false, profiles: [] });
    expect(afterApply.scriptDefaults).toEqual(readOnly.rules);
    expect(afterApply.localScriptLimits).toEqual(before.localScriptLimits);
    await expect(permissions.getByText('Read-only (applied copy)', { exact: true })).toBeVisible();

    phase('creating a custom profile from the displayed rules with the keyboard');
    await permissions.getByRole('button', { name: 'Duplicate', exact: true }).click();
    await expect(permissions.getByRole('heading', { name: 'New profile', exact: true })).toBeVisible();
    const profileName = permissions.getByRole('textbox', { name: 'Profile name', exact: true });
    await expect(profileName).toHaveValue('Read-only copy');
    await profileName.fill('Support');
    await permissions.getByRole('searchbox', { name: 'Search rules', exact: true }).fill('read chat');
    const readChat = permissions.locator('[data-rule="read_chat"]');
    await expect(readChat).toBeVisible();
    const allow = readChat.getByRole('radio', { name: 'Allow', exact: true });
    await allow.focus();
    await page.keyboard.press('Space');
    await expect(allow).toBeChecked();
    await expect(permissions.getByText('Unsaved changes', { exact: true })).toBeVisible();
    const [created] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === `${workspacePolicyPath}/profile`),
      permissions.getByRole('button', { name: 'Save profile', exact: true }).click(),
    ]);
    expect(created.status()).toBe(200);
    const createBody = created.request().postDataJSON();
    expect(Object.keys(createBody).sort()).toEqual(['change', 'policyRevision']);
    expect(createBody.policyRevision).toBe(afterApply.policyRevision);
    expect(createBody.change.kind).toBe('create');
    expect(createBody.change.profile.name).toBe('Support');
    expect(createBody.change.profile.id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/);
    const supportId = createBody.change.profile.id as string;
    const supportRules = { ...readOnly.rules, read_chat: 'allow' as const };
    expect(createBody.change.profile.rules).toEqual(supportRules);
    await expect(permissions.getByRole('heading', { name: 'Support', exact: true })).toBeVisible();
    const afterCreate = await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath);
    expect(afterCreate.scriptDefaults).toEqual(readOnly.rules);
    expect(afterCreate.profiles).toEqual([{ id: supportId, name: 'Support', rules: supportRules }]);

    phase('applying the custom profile to the workspace default');
    await permissions.getByRole('button', { name: 'Set as workspace default', exact: true }).click();
    dialog = page.getByRole('dialog', { name: 'Set workspace default', exact: true });
    await expect(dialog).toContainText('Use Support as the workspace default for script permissions.');
    await expect(dialog.getByRole('heading', { name: 'Additions', exact: true })).toBeVisible();
    await expect(dialog.getByRole('heading', { name: 'Restrictions', exact: true })).toHaveCount(0);
    await expect(dialog).toContainText('Read chat moves from Ask to Allow');
    await expect(dialog).not.toContainText('Applying this profile completes script setup');
    const [appliedSupport] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === workspacePolicyPath),
      dialog.getByRole('button', { name: 'Save workspace default', exact: true }).click(),
    ]);
    expect(appliedSupport.status()).toBe(200);
    expect(appliedSupport.request().postDataJSON()).toEqual({
      policyRevision: afterCreate.policyRevision,
      scriptsEnabled: afterCreate.scriptsEnabled,
      scriptDefaults: supportRules,
      localScriptLimits: afterCreate.localScriptLimits,
      cliDefaults: afterCreate.cliDefaults,
      configureScriptPolicy: true,
    });
    await expect(dialog).toHaveCount(0);
    const afterApplySupport = await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath);
    expect(afterApplySupport.scriptDefaults).toEqual(supportRules);
    await expect(permissions.getByText('Support (applied copy)', { exact: true })).toBeVisible();

    phase('editing and deleting the profile leaves the applied copy unchanged');
    await permissions.getByRole('button', { name: 'Edit rules', exact: true }).click();
    await expect(permissions.getByRole('heading', { name: 'Edit profile', exact: true })).toBeVisible();
    await expect(permissions.getByRole('textbox', { name: 'Profile name', exact: true })).toHaveValue('Support');
    await permissions.getByRole('searchbox', { name: 'Search rules', exact: true }).fill('read chat');
    const editReadChat = permissions.locator('[data-rule="read_chat"]');
    await expect(editReadChat).toBeVisible();
    await editReadChat.getByRole('radio', { name: 'Ask', exact: true }).check();
    const [updated] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === `${workspacePolicyPath}/profile`),
      permissions.getByRole('button', { name: 'Save profile', exact: true }).click(),
    ]);
    expect(updated.status()).toBe(200);
    expect(updated.request().postDataJSON()).toMatchObject({
      policyRevision: afterApplySupport.policyRevision,
      change: { kind: 'update', profile: { id: supportId, name: 'Support', rules: readOnly.rules } },
    });
    const afterEdit = await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath);
    expect(afterEdit.scriptDefaults).toEqual(supportRules);
    expect(afterEdit.profiles).toEqual([{ id: supportId, name: 'Support', rules: readOnly.rules }]);
    await expect(permissions.locator('[data-permissions-section="scripts"]').getByText('Custom', { exact: true })).toBeVisible();
    await permissions.getByRole('button', { name: 'Delete', exact: true }).click();
    dialog = page.getByRole('dialog', { name: 'Delete profile', exact: true });
    await expect(dialog).toContainText('Delete Support? Applied workspace defaults and chats keep their current rules.');
    const [deleted] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === `${workspacePolicyPath}/profile`),
      dialog.getByRole('button', { name: 'Delete profile', exact: true }).click(),
    ]);
    expect(deleted.status()).toBe(200);
    expect(deleted.request().postDataJSON()).toMatchObject({
      policyRevision: afterEdit.policyRevision,
      change: { kind: 'delete', id: supportId },
    });
    await expect(dialog).toHaveCount(0);
    const afterDelete = await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath);
    expect(afterDelete.scriptDefaults).toEqual(supportRules);
    expect(afterDelete.profiles).toEqual([]);

    phase('reloading at compact width keeps the applied copy and touch targets');
    await page.setViewportSize({ width: 390, height: 740 });
    await page.reload();
    await page.getByRole('button', { name: 'Menu', exact: true }).click();
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const compact = page.getByRole('dialog', { name: 'Settings', exact: true });
    await compact.getByRole('tab', { name: 'Permissions', exact: true }).click();
    const compactScripts = compact.locator('[data-permissions-section="scripts"]');
    await expect(compactScripts.getByRole('switch', { name: 'Allow agent commands', exact: true })).toBeVisible();
    await expect(compactScripts.getByText('Custom', { exact: true })).toBeVisible();
    expect(await compact.evaluate(element => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
    const compactProfiles = compact.getByRole('group', { name: 'Profiles', exact: true });
    const profileButtons = compactProfiles.getByRole('button');
    const profileButtonCount = await profileButtons.count();
    expect(profileButtonCount).toBeGreaterThanOrEqual(5);
    for (let index = 0; index < profileButtonCount; index += 1) {
      const box = await profileButtons.nth(index).boundingBox();
      expect(box?.height ?? 0).toBeGreaterThanOrEqual(44);
    }
    await compact.getByRole('button', { name: 'New profile', exact: true }).click();
    await expect(compact.getByRole('heading', { name: 'New profile', exact: true })).toBeVisible();
    await compact.getByRole('searchbox', { name: 'Search rules', exact: true }).fill('read chat');
    const compactReadChat = compact.locator('[data-rule="read_chat"]');
    await expect(compactReadChat).toBeVisible();
    const labels = compactReadChat.locator('label');
    const labelCount = await labels.count();
    expect(labelCount).toBeGreaterThanOrEqual(3);
    for (let index = 0; index < labelCount; index += 1) {
      const box = await labels.nth(index).boundingBox();
      expect(box?.height ?? 0).toBeGreaterThanOrEqual(44);
    }
    expect(await compact.evaluate(element => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'local' });
}, 180_000);
