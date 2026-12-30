import { expect, test } from 'bun:test';
import { chromium } from 'playwright';
import { expect as browserExpect } from 'playwright/test';
import type { CDPSession, Locator, Page } from 'playwright';
import { closeChromiumBrowser, withChromiumFixture } from '../../support/chromium-fixture.js';
import { setTypography } from '../../support/typography.js';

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

function waitFrames(page: Page, count: number): Promise<void> {
  return page.evaluate(
    (frames) =>
      new Promise<void>((resolve) => {
        let remaining = frames;
        const step = () => (--remaining <= 0 ? resolve() : requestAnimationFrame(step));
        requestAnimationFrame(step);
      }),
    count,
  );
}

async function waitForBottomEdgeScroll(dialog: Locator): Promise<number> {
  await browserExpect.poll(() =>
    dialog.evaluate((element) => {
      const body = element.querySelector(':scope > div.overflow-y-auto');
      const list = element.querySelector('ol');
      const row = element.querySelector('[data-grouping-field="executor"]');
      if (!body || !list || !row) return false;
      const bodyRect = body.getBoundingClientRect();
      const listRect = list.getBoundingClientRect();
      const rowRect = row.getBoundingClientRect();
      return (
        Math.abs(rowRect.bottom - listRect.bottom) < 3 &&
        listRect.bottom <= bodyRect.bottom + 2 &&
        listRect.top < bodyRect.top - 20
      );
    }),
  ).toBe(true);
  return (await dialog.locator('ol').boundingBox())!.y;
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

    const activityRow = dialog.locator('[data-grouping-field="activity"]');
    const activityBox = (await activityRow.boundingBox())!;
    await page.mouse.move(project.x, project.y);
    await page.mouse.down();
    await page.mouse.move(project.x, activityBox.y + activityBox.height / 2 + 12, { steps: 4 });
    await browserExpect
      .poll(() => activityRow.evaluate((element) => element.style.transform))
      .toContain('translateY(-');
    await page.mouse.move(project.x, project.y);
    await page.mouse.up();
    expect(await activityRow.evaluate((element) => getComputedStyle(element).transform)).toBe('none');
    const subMidpointDrag = Math.floor(activityBox.height / 2) - 4;
    await page.mouse.move(project.x, project.y);
    await page.mouse.down();
    await page.mouse.move(project.x, project.y + subMidpointDrag, { steps: 2 });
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

    await setGroupings(dialog, ['Project path', 'Activity', 'Status']);
    const first = await center(handle(dialog, 'Project path'));
    await page.mouse.move(first.x, first.y);
    await page.mouse.down();
    await page.mouse.move(first.x, first.y + 12, { steps: 3 });
    await dialog.getByRole('tab', { name: 'Layout', exact: true }).press('Enter');
    await page.mouse.move(first.x, first.y + 14);
    await page.mouse.up();
    await dialog.getByRole('tab', { name: 'Grouping', exact: true }).click();
    expect(await order(dialog)).toEqual(['project', 'activity', 'status']);

    await setTypography(page, { interfaceFont: 'departure-mono', interfaceFontSize: '18' });
    await page.setViewportSize({ width: 320, height: 800 });
    await setGroupings(dialog, ['Executor', 'Project path', 'Activity', 'Status']);
    const activityBefore = (await dialog.locator('[data-grouping-field="activity"]').boundingBox())!.height;
    const resizeFrom = await center(handle(dialog, 'Executor'));
    const resizeTo = await center(handle(dialog, 'Status'));
    await page.mouse.move(resizeFrom.x, resizeFrom.y);
    await page.mouse.down();
    await page.mouse.move(resizeFrom.x, resizeFrom.y + 12, { steps: 3 });
    await page.setViewportSize({ width: 640, height: 800 });
    await browserExpect
      .poll(async () => (await dialog.locator('[data-grouping-field="activity"]').boundingBox())!.height)
      .toBeLessThan(activityBefore);
    await browserExpect(dialog.locator('[data-grouping-field][style*="translate"]')).toHaveCount(0);
    await page.mouse.move(resizeTo.x, resizeTo.y, { steps: 4 });
    await page.mouse.up();
    expect(await order(dialog)).toEqual(['executor', 'project', 'activity', 'status']);
    assertNoBrowserErrors();
  });
}, 120_000);

test('the handle menu moves rows, and short viewports keep moved rows in view', async () => {
  await withChromiumFixture('sidebar-grouping-short-viewport', async ({ page, context, assertNoBrowserErrors, integration }) => {
    await page.goto(integration.garcon.baseUrl);
    const dialog = await openGrouping(page);
    await setGroupings(dialog, ['Executor', 'Project path', 'Activity', 'Status']);

    await handle(dialog, 'Status').click();
    const removeStatus = await center(
      dialog.getByRole('button', { name: 'Remove Status grouping', exact: true }),
    );
    await page.mouse.click(removeStatus.x, removeStatus.y);
    await browserExpect(page.getByRole('menu')).toHaveCount(0);
    await browserExpect(handle(dialog, 'Status')).toBeFocused();
    expect(await order(dialog)).toEqual(['executor', 'project', 'activity', 'status']);

    await handle(dialog, 'Status').click();
    await browserExpect(page.getByRole('menuitem', { name: 'Move down', exact: true })).toBeDisabled();
    const moveUp = await center(page.getByRole('menuitem', { name: 'Move up', exact: true }));
    await page.mouse.move(moveUp.x, moveUp.y);
    await page.mouse.down();
    await page.keyboard.press('Escape');
    await page.mouse.up();
    await browserExpect(page.getByRole('menu')).toHaveCount(0);
    expect(await order(dialog)).toEqual(['executor', 'project', 'activity', 'status']);

    await handle(dialog, 'Status').click();
    await browserExpect(page.getByRole('menuitem', { name: 'Move down', exact: true })).toBeDisabled();
    await page.getByRole('menuitem', { name: 'Move up', exact: true }).click();
    await browserExpect.poll(() => order(dialog)).toEqual(['executor', 'project', 'status', 'activity']);
    await browserExpect(page.getByRole('menu')).toHaveCount(0);
    await browserExpect(handle(dialog, 'Status')).toBeFocused();
    await page.keyboard.press('Enter');
    await page.keyboard.press('Tab');
    await browserExpect(page.getByRole('menu')).toHaveCount(0);
    await browserExpect(
      dialog.getByRole('button', { name: 'Remove Status grouping', exact: true }),
    ).toBeFocused();
    await handle(dialog, 'Status').focus();
    await page.keyboard.press('Enter');
    await page.keyboard.press('ArrowUp');
    await browserExpect(page.getByRole('menu')).toHaveCount(1);
    await browserExpect(page.getByRole('menuitem', { name: 'Move down', exact: true })).toBeFocused();
    expect(await order(dialog)).toEqual(['executor', 'project', 'status', 'activity']);
    await page.keyboard.press('Shift+Tab');
    await browserExpect(page.getByRole('menu')).toHaveCount(0);
    await browserExpect(
      dialog.getByRole('switch', { name: 'Combine nested paths', exact: true }),
    ).toBeFocused();
    await handle(dialog, 'Status').focus();
    await page.keyboard.press('Enter');
    await page.keyboard.press('Escape');
    await browserExpect(page.getByRole('menu')).toHaveCount(0);
    await browserExpect(dialog).toBeVisible();
    await browserExpect(handle(dialog, 'Status')).toBeFocused();

    const dragged = await center(handle(dialog, 'Status'));
    await page.mouse.move(dragged.x, dragged.y);
    await page.mouse.down();
    await page.mouse.move(dragged.x + 80, dragged.y, { steps: 4 });
    await page.mouse.up();
    await browserExpect(page.getByRole('menu')).toHaveCount(0);

    await page.mouse.move(dragged.x, dragged.y);
    await page.mouse.down();
    await page.mouse.move(dragged.x, dragged.y + 2);
    await page.keyboard.press('Escape');
    await browserExpect(dialog).toBeVisible();
    await page.mouse.up();
    await browserExpect(page.getByRole('menu')).toHaveCount(0);
    expect(await order(dialog)).toEqual(['executor', 'project', 'status', 'activity']);

    await page.mouse.move(dragged.x, dragged.y);
    await page.mouse.down();
    await page.mouse.move(dragged.x, dragged.y + 12, { steps: 3 });
    await page.keyboard.press('Escape');
    await page.mouse.up();
    await browserExpect(page.getByRole('menu')).toHaveCount(0);

    const pendingStart = await center(handle(dialog, 'Status'));
    const activityCenter = await center(handle(dialog, 'Activity'));
    await page.mouse.move(pendingStart.x, pendingStart.y);
    await page.mouse.down();
    await page.keyboard.press('Enter');
    await browserExpect(page.getByRole('menu')).toHaveCount(0);
    await page.mouse.move(activityCenter.x, activityCenter.y + 40, { steps: 4 });
    await page.mouse.up();
    await browserExpect(page.getByRole('menu')).toHaveCount(0);
    await browserExpect.poll(() => order(dialog)).toEqual(['executor', 'project', 'activity', 'status']);
    await browserExpect(handle(dialog, 'Status')).toBeFocused();
    await page.keyboard.press('ArrowUp');
    await browserExpect.poll(() => order(dialog)).toEqual(['executor', 'project', 'status', 'activity']);

    await page.setViewportSize({ width: 390, height: 340 });
    const cdp = await context.newCDPSession(page);
    await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: true });
    const tapped = await center(handle(dialog, 'Status'));
    await touch(cdp, 'touchStart', tapped.x, tapped.y);
    await touch(cdp, 'touchMove', tapped.x + 6, tapped.y + 6);
    await touch(cdp, 'touchEnd');
    await page.getByRole('menuitem', { name: 'Move down', exact: true }).click();
    await browserExpect.poll(() => order(dialog)).toEqual(['executor', 'project', 'activity', 'status']);
    await browserExpect(page.getByRole('menu')).toHaveCount(0);

    const scrollBody = dialog.locator(':scope > div.overflow-y-auto');
    const cancelFirst = await center(handle(dialog, 'Executor'));
    await touch(cdp, 'touchStart', cancelFirst.x, cancelFirst.y);
    await touch(cdp, 'touchMove', cancelFirst.x, cancelFirst.y + 12);
    await touch(cdp, 'touchMove', cancelFirst.x, 330);
    await waitForBottomEdgeScroll(dialog);
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchCancel', touchPoints: [] });
    await browserExpect(handle(dialog, 'Executor')).toBeFocused();
    await browserExpect.poll(async () => {
      const box = (await handle(dialog, 'Executor').boundingBox())!;
      const bodyBox = (await scrollBody.boundingBox())!;
      return box.y >= bodyBox.y - 1 && box.y + box.height <= bodyBox.y + bodyBox.height + 1;
    }).toBe(true);
    expect(await order(dialog)).toEqual(['executor', 'project', 'activity', 'status']);

    const escapeFirst = await center(handle(dialog, 'Executor'));
    await page.mouse.move(escapeFirst.x, escapeFirst.y);
    await page.mouse.down();
    await page.mouse.move(escapeFirst.x, escapeFirst.y + 10);
    await page.mouse.move(escapeFirst.x, 330);
    await waitForBottomEdgeScroll(dialog);
    await page.keyboard.press('Escape');
    await page.mouse.up();
    await browserExpect(handle(dialog, 'Executor')).toBeFocused();
    await browserExpect.poll(async () => {
      const box = (await handle(dialog, 'Executor').boundingBox())!;
      const bodyBox = (await scrollBody.boundingBox())!;
      return box.y >= bodyBox.y - 1 && box.y + box.height <= bodyBox.y + bodyBox.height + 1;
    }).toBe(true);
    expect(await order(dialog)).toEqual(['executor', 'project', 'activity', 'status']);

    const sameSlotFirst = await center(handle(dialog, 'Executor'));
    await page.mouse.move(sameSlotFirst.x, sameSlotFirst.y);
    await page.mouse.down();
    await page.mouse.move(sameSlotFirst.x, sameSlotFirst.y + 10);
    await page.mouse.move(sameSlotFirst.x, 330);
    const listTop = await waitForBottomEdgeScroll(dialog);
    await page.mouse.move(sameSlotFirst.x, listTop + 10);
    await page.mouse.up();
    await browserExpect(handle(dialog, 'Executor')).toBeFocused();
    await browserExpect.poll(async () => {
      const box = (await handle(dialog, 'Executor').boundingBox())!;
      const bodyBox = (await scrollBody.boundingBox())!;
      return box.y >= bodyBox.y - 1 && box.y + box.height <= bodyBox.y + bodyBox.height + 1;
    }).toBe(true);
    expect(await order(dialog)).toEqual(['executor', 'project', 'activity', 'status']);

    await handle(dialog, 'Status').scrollIntoViewIfNeeded();
    await handle(dialog, 'Status').focus();
    await page.keyboard.press('Home');
    await browserExpect.poll(() => scrollBody.evaluate((element) => element.scrollTop)).toBe(0);
    await page.keyboard.press('Enter');
    const offscreenMenu = page.getByRole('menu');
    await browserExpect(offscreenMenu).toBeVisible();
    await browserExpect.poll(async () => {
      const box = (await offscreenMenu.boundingBox())!;
      return box.y >= 0 && box.y + box.height <= 340;
    }).toBe(true);
    await page.keyboard.press('Escape');
    await browserExpect(offscreenMenu).toHaveCount(0);

    await page.setViewportSize({ width: 390, height: 640 });
    await handle(dialog, 'Status').click();
    await browserExpect(offscreenMenu).toBeVisible();
    await page.setViewportSize({ width: 390, height: 340 });
    await browserExpect.poll(async () => {
      const box = (await offscreenMenu.boundingBox())!;
      return box.y >= 0 && box.y + box.height <= 340;
    }).toBe(true);
    await page.keyboard.press('Escape');
    await browserExpect(offscreenMenu).toHaveCount(0);

    const pendingScrollStatus = await center(handle(dialog, 'Status'));
    const pendingScrollBefore = await scrollBody.evaluate((element) => element.scrollTop);
    expect(pendingScrollBefore).toBeGreaterThan(40);
    await page.mouse.move(pendingScrollStatus.x, pendingScrollStatus.y);
    await page.mouse.down();
    await page.mouse.wheel(0, -240);
    await browserExpect
      .poll(() => scrollBody.evaluate((element) => element.scrollTop))
      .toBeLessThan(pendingScrollBefore - 40);
    await page.mouse.up();
    await browserExpect(page.getByRole('menu')).toHaveCount(0);

    const pendingEscapeStatus = await center(handle(dialog, 'Status'));
    const pendingEscapeScrollBefore = await scrollBody.evaluate((element) => element.scrollTop);
    await page.mouse.move(pendingEscapeStatus.x, pendingEscapeStatus.y);
    await page.mouse.down();
    await page.mouse.wheel(0, -240);
    await browserExpect
      .poll(() => scrollBody.evaluate((element) => element.scrollTop))
      .toBeLessThan(pendingEscapeScrollBefore - 40);
    await page.keyboard.press('Escape');
    await page.mouse.up();
    await browserExpect(page.getByRole('menu')).toHaveCount(0);
    await browserExpect(handle(dialog, 'Status')).toBeFocused();
    await browserExpect.poll(async () => {
      const box = (await handle(dialog, 'Status').boundingBox())!;
      const bodyBox = (await scrollBody.boundingBox())!;
      return box.y >= bodyBox.y - 1 && box.y + box.height <= bodyBox.y + bodyBox.height + 1;
    }).toBe(true);

    await scrollBody.evaluate((element) => {
      const row = element.querySelector('[data-grouping-field="project"]')!;
      const bodyRect = element.getBoundingClientRect();
      const rowRect = row.getBoundingClientRect();
      element.scrollTop += rowRect.top - bodyRect.top - bodyRect.height / 2 + rowRect.height / 2;
    });
    const pendingArrowScroll = await scrollBody.evaluate((element) => element.scrollTop);
    expect(pendingArrowScroll).toBeGreaterThan(20);
    const pendingProject = await center(handle(dialog, 'Project path'));
    await page.mouse.move(pendingProject.x, pendingProject.y);
    await page.mouse.down();
    const arrowCapture = await page.evaluateHandle(() => {
      const capture = { prevented: null as boolean | null };
      window.addEventListener(
        'keydown',
        (event) => {
          if (event.key === 'ArrowUp') capture.prevented = event.defaultPrevented;
        },
        { once: true },
      );
      return capture;
    });
    await page.keyboard.press('ArrowUp');
    expect(await arrowCapture.evaluate((capture) => capture.prevented)).toBe(true);
    await arrowCapture.dispose();
    await waitFrames(page, 24);
    expect(await scrollBody.evaluate((element) => element.scrollTop)).toBe(pendingArrowScroll);
    await page.mouse.move(pendingProject.x, pendingProject.y + 6);
    await page.mouse.up();
    expect(await order(dialog)).toEqual(['executor', 'project', 'activity', 'status']);

    await scrollBody.evaluate((element) => {
      const row = element.querySelector('[data-grouping-field="executor"]')!;
      const bodyRect = element.getBoundingClientRect();
      const rowRect = row.getBoundingClientRect();
      element.scrollTop += rowRect.top - bodyRect.top - bodyRect.height / 2 + rowRect.height / 2;
    });
    const wheelStartScroll = await scrollBody.evaluate((element) => element.scrollTop);
    const wheelFirst = await center(handle(dialog, 'Executor'));
    await page.mouse.move(wheelFirst.x, wheelFirst.y);
    await page.mouse.down();
    await page.mouse.move(wheelFirst.x, wheelFirst.y + 6);
    await page.mouse.wheel(0, 140);
    await browserExpect
      .poll(() => scrollBody.evaluate((element) => element.scrollTop))
      .toBeGreaterThan(wheelStartScroll + 40);
    await browserExpect
      .poll(async () => {
        const draggedRow = dialog.locator('[data-grouping-field="executor"]');
        const siblingRow = dialog.locator('[data-grouping-field="project"]');
        const draggedTransform = await draggedRow.evaluate((element) => element.style.transform);
        const siblingTransform = await siblingRow.evaluate((element) => element.style.transform);
        return draggedTransform.includes('translateY(') && siblingTransform.includes('translateY(-');
      })
      .toBe(true);
    await page.mouse.up();
    await browserExpect.poll(() => order(dialog)).not.toEqual(['executor', 'project', 'activity', 'status']);
    await setGroupings(dialog, ['Executor', 'Project path', 'Activity', 'Status']);

    const first = await center(handle(dialog, 'Executor'));
    await touch(cdp, 'touchStart', first.x, first.y);
    await touch(cdp, 'touchMove', first.x, first.y + 10);
    await touch(cdp, 'touchMove', first.x, 330);
    await waitForBottomEdgeScroll(dialog);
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

test('narrow coarse-pointer screens keep dialog height steady across groupings', async () => {
  const browser = await chromium.launch({
    headless: true,
    ignoreDefaultArgs: ['--hide-scrollbars'],
  });
  try {
    await withChromiumFixture('sidebar-grouping-coarse-height', async ({ integration, watchBrowserErrors, assertNoBrowserErrors }) => {
      const context = await browser.newContext({
        viewport: { width: 320, height: 800 },
        hasTouch: true,
        serviceWorkers: 'block',
      });
      watchBrowserErrors(context);
      try {
        await context.addInitScript((authToken) => {
          if (location.hostname !== '127.0.0.1') return;
          if (!globalThis.localStorage.getItem('bearer-token')) {
            globalThis.localStorage.setItem('bearer-token', JSON.stringify({ token: authToken, epoch: null }));
          }
          if (!globalThis.localStorage.getItem('pref_local_settings')) {
            globalThis.localStorage.setItem('pref_local_settings', JSON.stringify({ allowDirectChats: true }));
          }
        }, integration.garcon.authToken!);
        const page = await context.newPage();
        await page.goto(integration.garcon.baseUrl);
        await page.getByRole('button', { name: 'Menu', exact: true }).click();
        await page.getByRole('button', { name: 'More actions', exact: true }).click();
        await page.getByRole('menuitem', { name: 'Configure sidebar', exact: true }).click();
        const dialog = page.getByRole('dialog', { name: 'Configure sidebar', exact: true });
        await page.evaluate(() => document.fonts.ready);
        const height = () => dialog.evaluate((element) => element.getBoundingClientRect().height);
        const layoutHeight = await height();
        await dialog.getByRole('tab', { name: 'Grouping', exact: true }).click();
        for (const field of ['Project path', 'Activity', 'Executor', 'Status']) {
          await dialog.getByRole('button', { name: `Add ${field} grouping`, exact: true }).click();
          expect(await height()).toBe(layoutHeight);
        }
        await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
        await browserExpect(dialog).toHaveCount(0);

        await page.setViewportSize({ width: 320, height: 900 });
        await setTypography(page, { interfaceFont: 'departure-mono', interfaceFontSize: '16' });
        const moreActions = page.getByRole('button', { name: 'More actions', exact: true });
        if (!(await moreActions.isVisible())) {
          await page.getByRole('button', { name: 'Menu', exact: true }).click();
        }
        await moreActions.click();
        await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
        await page.getByRole('tab', { name: 'Behavior', exact: true }).click();
        await page.getByRole('button', { name: 'Restart setup wizard', exact: true }).click();
        const welcome = page.getByRole('dialog', { name: 'One workspace for your agents', exact: true });
        await browserExpect(welcome).toBeVisible();
        await welcome.getByRole('button', { name: 'Continue', exact: true }).click();
        const theme = page.getByRole('dialog', { name: 'Choose your theme', exact: true });
        await browserExpect(theme).toBeVisible();
        await theme.getByRole('button', { name: 'Continue', exact: true }).click();
        const wizard = page.getByRole('dialog', { name: 'Arrange your sidebar', exact: true });
        await browserExpect(wizard).toBeVisible();
        await page.evaluate(() => document.fonts.ready);
        const wizardHeight = () => wizard.evaluate((element) => element.getBoundingClientRect().height);
        const wizardLayoutHeight = await wizardHeight();
        await wizard.getByRole('tab', { name: 'Grouping', exact: true }).click();
        expect(await wizardHeight()).toBe(wizardLayoutHeight);
        for (const field of ['Project path', 'Activity', 'Executor', 'Status']) {
          await wizard.getByRole('button', { name: `Add ${field} grouping`, exact: true }).click();
          expect(await wizardHeight()).toBe(wizardLayoutHeight);
        }
        const nestedStyle = await wizard
          .locator('label', { hasText: 'Combine nested paths' })
          .evaluate((element) => {
            const style = getComputedStyle(element);
            return {
              fontFamily: style.fontFamily,
              fontSize: style.fontSize,
              paddingLeft: style.paddingLeft,
            };
          });
        expect(nestedStyle.fontFamily).toContain('Departure Mono');
        expect(nestedStyle.fontSize).toBe('16px');
        expect(nestedStyle.paddingLeft).toBe('12px');

        await setTypography(page, { interfaceFont: 'departure-mono', interfaceFontSize: '20' });
        for (const viewportHeight of [1024, 1200]) {
          await page.setViewportSize({ width: 320, height: viewportHeight });
          await setGroupings(wizard, []);
          const emptyHeight = await wizardHeight();
          for (const field of ['Project path', 'Activity', 'Executor', 'Status']) {
            await wizard.getByRole('button', { name: `Add ${field} grouping`, exact: true }).click();
            expect(await wizardHeight()).toBe(emptyHeight);
          }
        }
        assertNoBrowserErrors();
      } finally {
        await context.close();
      }
    }, undefined, {}, browser);
  } finally {
    await closeChromiumBrowser(browser);
  }
}, 120_000);
