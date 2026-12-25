import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import type { ProviderEditorSnapshot } from '../../../contract/api-providers.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

test.each(['remote-controller-dials', 'remote-executor-dials'] as const)('provider access is a saved draft with responsive switches and executor pills (%s)', async (executionBackend) => {
  await withChromiumFixture(`provider-settings-${executionBackend}`, async ({ page, context, integration, assertNoBrowserErrors, withExpectedConsoleErrors }, phase) => {
    const { client, directAgents } = integration;
    const profileId = directAgents.openAi.provider.providerId;
    const workerLabel = 'Production build and review execution host';
    await client.patch(`/api/v1/executors/${client.executorId}`, { label: workerLabel });
    const offline = await client.post<{ id: string }>('/api/v1/executors', { label: 'Offline worker', direction: 'executor-connects' });
    const savedAccess = async () => (await client.get<ProviderEditorSnapshot>('/api/v1/api-providers')).assignments.assignments;
    let saves = 0;
    page.on('request', (request) => {
      if (new URL(request.url()).pathname === '/api/v1/api-providers' && ['POST', 'PUT'].includes(request.method())) saves++;
    });
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('dialog', { name: 'New Chat', exact: true })
      .getByRole('button', { name: 'Close', exact: true }).click();
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('tab', { name: 'Providers', exact: true }).click();
    const row = settings.locator(`[data-api-provider-id="${profileId}"]`);
    await browserExpect(row.locator('[data-slot="api-provider-executor"]')).toHaveCount(1);
    await browserExpect(row.getByRole('checkbox')).toHaveCount(0);
    await browserExpect(row.getByRole('button', { name: /^(Configure proxy|Proxy unavailable)/ })).toHaveCount(0);
    const edit = row.getByRole('button', { name: 'Edit Integration Fake OpenAI', exact: true });
    const artifacts = join(import.meta.dirname, '../../artifacts/chromium');
    await mkdir(artifacts, { recursive: true });
    const cdp = await context.newCDPSession(page);
    for (const width of [1440, 390, 320]) {
      phase(`provider editor at ${width}px`);
      await page.setViewportSize({ width, height: 900 });
      await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: width < 640 });
      await edit.click();
      const editor = page.getByRole('dialog').filter({ has: page.locator('#api-provider-label') });
      const local = editor.getByRole('switch', { name: 'Local', exact: true });
      const worker = editor.getByRole('switch', { name: workerLabel, exact: true });
      await browserExpect(local).toHaveAttribute('aria-checked', 'false');
      await browserExpect(worker).toHaveAttribute('aria-checked', 'true');
      await local.click();
      await worker.click();
      expect(saves).toBe(0);
      expect((await savedAccess()).local ?? []).not.toContain(profileId);
      await browserExpect(editor).toBeVisible();
      expect(await editor.evaluate(element => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
      const switchBounds = (await local.boundingBox())!;
      const editorBounds = (await editor.boundingBox())!;
      expect(switchBounds.x + switchBounds.width).toBeLessThanOrEqual(editorBounds.x + editorBounds.width);
      if (width < 640) {
        expect(await editor.locator('#api-provider-label').evaluate(element => parseFloat(getComputedStyle(element).fontSize))).toBeGreaterThanOrEqual(16);
      }
      await page.screenshot({ path: join(artifacts, `provider-editor-${executionBackend}-${width}.png`) });
      await editor.getByRole('button', { name: 'Cancel', exact: true }).click();
      await browserExpect(editor).toHaveCount(0);
    }
    phase('save access with Enter');
    await edit.click();
    const editor = page.getByRole('dialog').filter({ has: page.locator('#api-provider-label') });
    await editor.getByRole('switch', { name: 'Local', exact: true }).click();
    await editor.getByRole('switch', { name: 'Offline worker', exact: true }).click();
    await editor.locator('#api-provider-label').press('Enter');
    await browserExpect(editor).toHaveCount(0);
    expect(saves).toBe(1);
    for (const id of ['local', client.executorId, offline.id]) expect((await savedAccess())[id]).toContain(profileId);
    await browserExpect(row.locator('[data-slot="api-provider-executor"]')).toHaveCount(3);
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: 900 });
      await row.scrollIntoViewIfNeeded();
      expect(await row.evaluate(element => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
      await page.screenshot({ path: join(artifacts, `provider-list-${executionBackend}-${width}.png`) });
    }
    await cdp.detach();
    await page.setViewportSize({ width: 1440, height: 900 });
    phase('edit the shared proxy draft without saving the profile');
    await edit.click();
    await editor.getByRole('button', { name: 'Configure proxy (Inherit)' }).click();
    const proxy = page.getByRole('dialog', { name: 'Proxy settings', exact: true });
    await browserExpect(proxy).toContainText(workerLabel);
    await proxy.getByLabel('Mode', { exact: true }).click();
    await page.getByRole('option', { name: 'Custom', exact: true }).click();
    await browserExpect(proxy.getByLabel('Bypass (NO_PROXY)')).toHaveValue('localhost,127.0.0.1');
    await proxy.getByLabel('Proxy for HTTP destinations').fill('http://proxy.invalid:3128');
    await proxy.getByLabel('Proxy for HTTP destinations').press('Enter');
    await browserExpect(editor.getByRole('button', { name: 'Configure proxy (Custom)' })).toBeVisible();
    await editor.getByRole('button', { name: 'Cancel', exact: true }).click();
    expect(saves).toBe(1);
    await browserExpect(editor).toHaveCount(0);

    phase('save a shared proxy without reinstating revoked executor access');
    await edit.click();
    await editor.getByRole('button', { name: 'Configure proxy (Inherit)' }).click();
    await browserExpect(proxy).toContainText('Offline worker');
    await proxy.getByLabel('Mode', { exact: true }).click();
    await page.getByRole('option', { name: 'Direct', exact: true }).click();
    await proxy.getByRole('button', { name: 'Apply', exact: true }).click();
    await browserExpect(editor.getByRole('button', { name: 'Configure proxy (Direct)' })).toBeVisible();
    expect(saves).toBe(1);
    await page.route(url => url.pathname === '/api/v1/api-providers' && url.searchParams.get('id') === profileId, async route => {
      await client.delete(`/api/v1/api-provider-assignments?executorId=${offline.id}&apiProviderId=${profileId}`);
      await route.continue();
    }, { times: 1 });
    await editor.getByRole('button', { name: 'Save', exact: true }).click();
    await browserExpect(editor).toHaveCount(0);
    expect(saves).toBe(2);
    const access = await savedAccess();
    expect(access[offline.id] ?? []).not.toContain(profileId);
    for (const id of ['local', client.executorId]) expect(access[id]).toContain(profileId);
    await edit.click();
    await browserExpect(editor.getByRole('button', { name: 'Configure proxy (Direct)' })).toBeVisible();
    await editor.getByRole('button', { name: 'Cancel', exact: true }).click();
    await browserExpect(row.locator('[data-slot="api-provider-executor"]')).toHaveCount(2);

    phase('reject stale offline edits across browser tabs');
    const offlineSection = settings.getByRole('region', { name: 'Offline worker', exact: true });
    await browserExpect(offlineSection.getByRole('button', { name: /^(Configure proxy|Proxy unavailable)/ })).toHaveCount(0);
    await offlineSection.getByRole('button', { name: /Claude OAuth/ }).click();
    await offlineSection.getByRole('button', { name: 'Configure proxy (Inherit)' }).click();
    const second = await context.newPage();
    try {
      await second.goto(integration.garcon.baseUrl);
      await second.getByRole('button', { name: 'More actions', exact: true }).click();
      await second.getByRole('menuitem', { name: 'Settings', exact: true }).click();
      await second.getByRole('tab', { name: 'Providers', exact: true }).click();
      const remote = second.getByRole('region', { name: 'Offline worker', exact: true });
      await remote.getByRole('button', { name: /Claude OAuth/ }).click();
      await remote.getByRole('button', { name: 'Configure proxy (Inherit)' }).click();
      const otherProxy = second.getByRole('dialog', { name: 'Proxy settings', exact: true });
      await otherProxy.getByLabel('Mode', { exact: true }).click();
      await second.getByRole('option', { name: 'Direct', exact: true }).click();
      await otherProxy.getByRole('button', { name: 'Save', exact: true }).click();
      await browserExpect(remote.getByRole('button', { name: 'Configure proxy (Direct)' })).toBeVisible();
    } finally {
      await second.close();
    }
    await withExpectedConsoleErrors(['Failed to load resource: the server responded with a status of 409 (Conflict)'], async () => {
      await proxy.getByRole('button', { name: 'Save', exact: true }).click();
      await browserExpect(proxy.getByRole('alert')).toContainText('Settings changed elsewhere');
    });
    await proxy.getByRole('button', { name: 'Cancel', exact: true }).click();
    await browserExpect(offlineSection.getByRole('button', { name: 'Configure proxy (Direct)' })).toBeVisible();

    phase('fit the expanded proxy button on a narrow screen');
    await page.setViewportSize({ width: 320, height: 900 });
    const localSection = settings.getByRole('region', { name: 'Local', exact: true });
    await browserExpect(localSection.getByRole('button', { name: /^(Configure proxy|Proxy unavailable)/ })).toHaveCount(0);
    await localSection.getByRole('button', { name: /Claude OAuth/ }).click();
    const localProxy = localSection.getByRole('button', { name: 'Configure proxy (Inherit)' });
    await browserExpect(localProxy).toBeVisible();
    expect(await localProxy.evaluate(button => {
      const bounds = button.getBoundingClientRect();
      const container = button.parentElement!.getBoundingClientRect();
      return bounds.left >= container.left && bounds.right <= container.right && button.scrollWidth <= button.clientWidth;
    })).toBe(true);
    assertNoBrowserErrors();
  }, undefined, { executionBackend });
}, 120_000);
