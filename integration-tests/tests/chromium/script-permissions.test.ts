import { test } from 'bun:test';
import { expect } from 'playwright/test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { startOpenAiAndObserveStartupPreferences } from '../../support/startup-preferences-barrier.js';
import type { ChatScriptPolicySnapshot, WorkspaceScriptPolicySnapshot } from '../../../contract/script-permissions.js';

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
    const { masterEnabled, scriptPolicyConfigured, ...policy } =
      await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath);
    expect(masterEnabled).toBe(true);
    expect(scriptPolicyConfigured).toBe(false);
    expect(policy.scriptsEnabled).toBe(false);
    const enabled = await client.put<WorkspaceScriptPolicySnapshot>(workspacePolicyPath, { ...policy, scriptsEnabled: true });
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
    await expect.poll(() => dialog.getByRole('combobox').count()).toBeGreaterThan(1);
    await mode.selectOption('off');
    await expect(dialog.getByRole('combobox')).toHaveCount(1);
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

test('enabling Python makes schedule approvals reachable', async () => {
  await withChromiumFixture('script-approval', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const { client, directAgents, executionDirs, fakeProviders } = integration;
    const chatId = integration.newChatId();
    const started = await startOpenAiAndObserveStartupPreferences(integration, {
      chatId, content: 'Synthetic script approval', projectPath: executionDirs.project, agent: directAgents.openAi,
    });
    await client.waitForTurnTerminal(chatId, started.turnId);
    await page.setViewportSize({ width: 1680, height: 900 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('tab', { name: 'General', exact: true }).click();
    const general = settings.getByRole('tabpanel', { name: 'General', exact: true });
    phase('enabling scripts with unchanged rules');
    const scriptSchedule = general.locator('#schedule-enabled');
    await expect(scriptSchedule).toHaveCount(0);
    const before = await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath);
    expect(before).toMatchObject({ scriptPolicyConfigured: false, scriptsEnabled: false });
    const summary = general.getByText('Script defaults', { exact: true });
    await summary.click();
    const scripts = general.getByRole('switch', { name: 'Enable scripts', exact: true });
    await expect(scripts).not.toBeChecked();
    const [applied] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === workspacePolicyPath),
      general.getByRole('button', { name: 'Apply script defaults', exact: true }).click(),
    ]);
    expect(applied.status()).toBe(200);
    await expect(general.locator('#chat-id-discovery-enabled')).toHaveCount(0);
    await expect(general.locator('#tickets-enabled')).toBeChecked();
    await expect(general.getByRole('button', { name: 'Save', exact: true })).toBeDisabled();
    await scripts.click();
    const [saved] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'PUT'
        && new URL(response.url()).pathname === workspacePolicyPath),
      general.getByRole('button', { name: 'Save', exact: true }).click(),
    ]);
    expect(saved.status()).toBe(200);
    await expect(general.getByRole('button', { name: 'Save', exact: true })).toBeDisabled();
    await expect(scripts).toBeChecked();
    await summary.click();
    await expect(scriptSchedule).toHaveCount(0);
    const policy = await client.get<WorkspaceScriptPolicySnapshot>(workspacePolicyPath);
    expect(policy).toMatchObject({ scriptPolicyConfigured: true, scriptsEnabled: true });
    expect(policy.scriptDefaults).toEqual(before.scriptDefaults);
    expect(policy.policyRevision).not.toBe(before.policyRevision);
    await page.keyboard.press('Escape');
    await expect(settings).toHaveCount(0);
    await expect(page.locator('[data-composer-control="script-permission"]:visible')).toBeVisible();

    const { masterEnabled: _master, scriptPolicyConfigured: _configured, ...enabledPolicy } = policy;
    await client.put(workspacePolicyPath, {
      ...enabledPolicy,
      scriptDefaults: { ...enabledPolicy.scriptDefaults, manage_schedules: 'allow' },
      localScriptLimits: { allowWorkspaceReads: true },
    });

    phase('waiting for the script schedule approval');
    const prompt = 'Synthetic script request';
    const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
    const turn = await client.runDirectChat({ chatId, content: prompt, agent: directAgents.openAi });
    if (!turn.turnId) throw new Error('Expected the script request turn');
    await held.received;
    expect(held.releaseText('<garcon-script>return create_schedule(after="60m", body="Synthetic future prompt.")</garcon-script>')).toBe(true);
    await expect.poll(() => client.get<ChatScriptPolicySnapshot>(chatPolicyUrl(chatId))).toMatchObject({
      effective: { schedule: { value: 'ask' } },
      approval: { operation: { summary: 'create_schedule' } },
    });

    phase('denying the script schedule directly from the visible non-owner chat');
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
    const { masterEnabled, scriptPolicyConfigured, ...policy } = await client.get<WorkspaceScriptPolicySnapshot>(policyPath);
    expect(masterEnabled).toBe(true);
    expect(scriptPolicyConfigured).toBe(false);
    await client.put(policyPath, {
      ...policy,
      scriptsEnabled: true,
      scriptDefaults: { ...policy.scriptDefaults, read_chat: 'ask' },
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
    const outcome = page.locator('[data-script-outcome="error"]');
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
    await expect(feed.locator('[data-script-outcome="ok"]')).toBeVisible();
    await client.waitForTurnTerminal(source, grantedTurn);
    const { sessionGrants, scriptPermissions } = await readPolicy();
    expect(sessionGrants).toHaveLength(1);
    const [grant] = sessionGrants;
    expect(grant.operation).toEqual(approval?.operation);

    const reusedTurn = await requestRead('Synthetic reuse of the session grant');
    const countSuccesses = async () => (await client.getMessages(source)).messages.filter(({ message }) =>
      message.type === 'transcript-notice' && message.detail?.type === 'script-outcome' && message.detail.status === 'ok',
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
