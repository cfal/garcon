import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import type { CDPSession, Locator, Page } from 'playwright';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

async function openGrouping(page: Page): Promise<Locator> {
  await page.getByRole('button', { name: 'More actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Configure sidebar', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Configure sidebar', exact: true });
  await dialog.getByRole('tab', { name: 'Grouping', exact: true }).click();
  return dialog;
}

async function setGroupings(dialog: Locator, fields: string[]): Promise<void> {
  const remove = dialog.getByRole('button', { name: /^Remove .* grouping$/ });
  for (let remaining = await remove.count(); remaining > 0; remaining--) await remove.first().click();
  for (const field of fields) {
    await dialog.getByRole('button', { name: `Add ${field} grouping`, exact: true }).click();
  }
}

async function order(dialog: Locator): Promise<(string | null)[]> {
  return dialog.locator('[data-grouping-field]').evaluateAll((rows) =>
    rows.map((row) => row.getAttribute('data-grouping-field')));
}

async function center(locator: Locator): Promise<{ x: number; y: number }> {
  await locator.scrollIntoViewIfNeeded();
  const bounds = (await locator.boundingBox())!;
  return { x: bounds.x + bounds.width / 2, y: bounds.y + bounds.height / 2 };
}

function handle(dialog: Locator, field: string): Locator {
  return dialog.getByRole('button', { name: `Reorder ${field}`, exact: true });
}

function touch(cdp: CDPSession, type: 'touchStart' | 'touchMove' | 'touchEnd', x = 0, y = 0) {
  return cdp.send('Input.dispatchTouchEvent', { type, touchPoints: type === 'touchEnd' ? [] : [{ x, y }] });
}

test('grouping rows reorder by mouse, touch, and keyboard, and Escape cancels only the drag', async () => {
  await withChromiumFixture('sidebar-grouping-order', async ({ page, context, assertNoBrowserErrors, integration }) => {
    await page.goto(integration.garcon.baseUrl);
    let dialog = await openGrouping(page);
    await setGroupings(dialog, ['Project path', 'Activity', 'Status']);
    expect(await order(dialog)).toEqual(['project', 'activity', 'status']);

    const status = await center(handle(dialog, 'Status'));
    const project = await center(handle(dialog, 'Project path'));
    await page.mouse.move(status.x, status.y);
    await page.mouse.down();
    await page.mouse.move(project.x, project.y - 40, { steps: 8 });
    await page.keyboard.press('Escape');
    await browserExpect(dialog).toBeVisible();
    await page.mouse.up();
    expect(await order(dialog)).toEqual(['project', 'activity', 'status']);

    await page.mouse.move(status.x, status.y);
    await page.mouse.down();
    await page.mouse.move(project.x, project.y - 40, { steps: 8 });
    await page.mouse.up();
    await browserExpect.poll(() => order(dialog)).toEqual(['status', 'project', 'activity']);
    await browserExpect(handle(dialog, 'Status')).toBeFocused();

    await page.keyboard.press('ArrowDown');
    await browserExpect.poll(() => order(dialog)).toEqual(['project', 'status', 'activity']);
    await browserExpect(handle(dialog, 'Status')).toBeFocused();

    await dialog.getByRole('button', { name: 'Apply', exact: true }).click();
    await browserExpect(dialog).toHaveCount(0);
    await page.reload();
    dialog = await openGrouping(page);
    expect(await order(dialog)).toEqual(['project', 'status', 'activity']);

    await page.setViewportSize({ width: 390, height: 844 });
    const cdp = await context.newCDPSession(page);
    await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: true });
    const from = await center(handle(dialog, 'Project path'));
    const to = await center(handle(dialog, 'Activity'));
    await touch(cdp, 'touchStart', from.x, from.y);
    for (let step = 1; step <= 8; step++) {
      await touch(cdp, 'touchMove', from.x, from.y + ((to.y + 40 - from.y) * step) / 8);
    }
    await touch(cdp, 'touchEnd');
    await browserExpect.poll(() => order(dialog)).toEqual(['status', 'activity', 'project']);
    assertNoBrowserErrors();
  });
}, 120_000);

test('list changes during a drag cancel it without blocking later drags', async () => {
  await withChromiumFixture('sidebar-grouping-drag-cancel', async ({ page, assertNoBrowserErrors, integration }) => {
    await page.goto(integration.garcon.baseUrl);
    const dialog = await openGrouping(page);
    for (const action of ['Remove Project path grouping', 'Remove Status grouping', 'Reset']) {
      await setGroupings(dialog, ['Project path', 'Activity', 'Status']);
      const status = await center(handle(dialog, 'Status'));
      const project = await center(handle(dialog, 'Project path'));
      await page.mouse.move(status.x, status.y);
      await page.mouse.down();
      await page.mouse.move(project.x, project.y, { steps: 6 });
      await dialog.getByRole('button', { name: action, exact: true }).press('Enter');
      const remaining = action === 'Reset' ? []
        : action === 'Remove Status grouping' ? ['project', 'activity'] : ['activity', 'status'];
      await browserExpect.poll(() => order(dialog)).toEqual(remaining);
      await browserExpect(dialog.locator('[data-grouping-field][style*="translate"]')).toHaveCount(0);
      await page.mouse.up();
      expect(await order(dialog)).toEqual(remaining);

      await setGroupings(dialog, ['Executor', 'Project path']);
      const from = await center(handle(dialog, 'Project path'));
      const to = await center(handle(dialog, 'Executor'));
      await page.mouse.move(from.x, from.y);
      await page.mouse.down();
      await page.mouse.move(to.x, to.y - 20, { steps: 6 });
      await page.mouse.up();
      await browserExpect.poll(() => order(dialog)).toEqual(['project', 'executor']);
    }
    assertNoBrowserErrors();
  });
}, 120_000);

test('the handle menu moves rows, and short viewports keep moved rows in view', async () => {
  await withChromiumFixture('sidebar-grouping-short-viewport', async ({ page, context, assertNoBrowserErrors, integration }) => {
    await page.goto(integration.garcon.baseUrl);
    const dialog = await openGrouping(page);
    await setGroupings(dialog, ['Executor', 'Project path', 'Activity', 'Status']);

    await handle(dialog, 'Status').click();
    await browserExpect(page.getByRole('menuitem', { name: 'Move down', exact: true })).toBeDisabled();
    await page.getByRole('menuitem', { name: 'Move up', exact: true }).click();
    await browserExpect.poll(() => order(dialog)).toEqual(['executor', 'project', 'status', 'activity']);
    await browserExpect(page.getByRole('menu')).toHaveCount(0);
    await browserExpect(handle(dialog, 'Status')).toBeFocused();
    await page.keyboard.press('Enter');
    await page.keyboard.press('Escape');
    await browserExpect(page.getByRole('menu')).toHaveCount(0);
    await browserExpect(dialog).toBeVisible();

    const dragged = await center(handle(dialog, 'Status'));
    await page.mouse.move(dragged.x, dragged.y);
    await page.mouse.down();
    await page.mouse.move(dragged.x, dragged.y + 12, { steps: 3 });
    await page.keyboard.press('Escape');
    await page.mouse.up();
    await browserExpect(page.getByRole('menu')).toHaveCount(0);

    await page.setViewportSize({ width: 390, height: 340 });
    const cdp = await context.newCDPSession(page);
    await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: true });
    const tapped = await center(handle(dialog, 'Status'));
    await touch(cdp, 'touchStart', tapped.x, tapped.y);
    await touch(cdp, 'touchEnd');
    await page.getByRole('menuitem', { name: 'Move down', exact: true }).click();
    await browserExpect.poll(() => order(dialog)).toEqual(['executor', 'project', 'activity', 'status']);
    await browserExpect(page.getByRole('menu')).toHaveCount(0);

    const first = await center(handle(dialog, 'Executor'));
    await touch(cdp, 'touchStart', first.x, first.y);
    await touch(cdp, 'touchMove', first.x, first.y + 10);
    await touch(cdp, 'touchMove', first.x, 330);
    await browserExpect.poll(async () => {
      const row = (await dialog.locator('[data-grouping-field="executor"]').boundingBox())!;
      const last = (await dialog.locator('ol').boundingBox())!;
      return Math.abs(row.y + row.height - last.y - last.height) < 3;
    }).toBe(true);
    await touch(cdp, 'touchEnd');
    await browserExpect.poll(() => order(dialog)).toEqual(['project', 'activity', 'status', 'executor']);

    const moved = handle(dialog, 'Executor');
    await browserExpect(moved).toBeInViewport({ ratio: 1 });
    for (const [key, expected] of [
      ['ArrowUp', ['executor', 'project', 'activity', 'status']],
      ['ArrowDown', ['project', 'activity', 'status', 'executor']],
    ] as const) {
      for (let step = 0; step < 3; step++) {
        const before = await order(dialog);
        await page.keyboard.press(key);
        await browserExpect.poll(() => order(dialog)).not.toEqual(before);
        await browserExpect(moved).toBeFocused();
        await browserExpect(moved).toBeInViewport({ ratio: 1 });
      }
      expect(await order(dialog)).toEqual([...expected]);
    }
    assertNoBrowserErrors();
  });
}, 120_000);
