import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import type { Locator, Page } from 'playwright';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { chatOnlyList } from '../../support/chat-list-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { createSidebarDelegationFixture } from '../../support/sidebar-delegation-fixture.js';
import { parseChatListResponse, type ChatListEntry } from '../../../contract/chat-list.js';
import { chatIdFromTimestamp } from '../../../contract/chat-id.js';

async function openSidebar(page: Page): Promise<void> {
  const mobile = page.viewportSize()!.width <= 768;
  await browserExpect(page.locator('.mobile-shell')).toHaveCount(mobile ? 1 : 0);
  const controls = page.locator('[data-slot="sidebar-controls-row"]');
  if (mobile && !(await controls.isVisible())) {
    await page.getByRole('button', { name: 'Menu', exact: true }).click();
  }
  await browserExpect(controls).toBeVisible();
}

async function openSidebarDisplay(page: Page): Promise<Locator> {
  await page.getByRole('button', { name: 'More actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Configure sidebar', exact: true }).click();
  return page.getByRole('dialog', { name: 'Configure sidebar', exact: true });
}

async function setSidebarGrouping(page: Page, grouping: 'No grouping' | 'Project'): Promise<void> {
  const dialog = await openSidebarDisplay(page);
  await dialog.getByRole('tab', { name: 'Grouping', exact: true }).click();
  const remove = dialog.getByRole('button', { name: /^Remove .* grouping$/ });
  for (let remaining = await remove.count(); remaining > 0; remaining--) await remove.first().click();
  if (grouping === 'Project') {
    await dialog.getByRole('button', { name: 'Add Executor grouping', exact: true }).click();
    await dialog.getByRole('button', { name: 'Add Project path grouping', exact: true }).click();
  }
  await dialog.getByRole('button', { name: 'Apply', exact: true }).click();
}

async function setChatItemLayout(page: Page, name: 'Single-line' | 'Compact' | 'Detailed'): Promise<void> {
  const dialog = await openSidebarDisplay(page);
  await dialog.getByRole('combobox', { name: 'Chat layout' }).selectOption({ label: name });
  await browserExpect(dialog.locator('[data-slot="sidebar-chat-summary"]')).toHaveCount(6);
  await dialog.getByRole('button', { name: 'Apply', exact: true }).click();
}

async function setDisplaySwitch(
  page: Page,
  name: 'Separate archived delegated chats' | 'Show project path',
  enabled: boolean,
): Promise<void> {
  const dialog = await openSidebarDisplay(page);
  await dialog.getByRole('switch', { name, exact: true }).setChecked(enabled);
  await dialog.getByRole('button', { name: 'Apply', exact: true }).click();
}

function virtualItem(element: Locator): Locator {
  return element.locator('xpath=ancestor::*[@data-sidebar-virtual-item]');
}

async function expectAlignedWithGroup(button: Locator): Promise<void> {
  const header = virtualItem(button).locator('xpath=preceding-sibling::*[1]');
  const chevron = header.locator('[data-sidebar-group-header] button > svg').first();
  const content = button.locator('[data-slot="sidebar-chat-summary"]');
  expect((await content.boundingBox())!.x).toBe((await chevron.boundingBox())!.x);
}

async function expectConnectedRails(upper: Locator, lower: Locator): Promise<void> {
  const from = (await upper.boundingBox())!;
  const to = (await lower.boundingBox())!;
  expect(to.x).toBe(from.x);
  expect(to.y).toBe(from.y + from.height);
}

async function expectConnectedGroupRails(page: Page): Promise<void> {
  const outgoing = page.locator('[data-sidebar-tree-outgoing]');
  await browserExpect(outgoing).toHaveCount(4);
  for (const rail of await outgoing.all()) {
    const next = virtualItem(rail).locator('xpath=following-sibling::*[1]');
    await expectConnectedRails(rail, next.locator('[data-sidebar-tree-incoming]'));
  }
}

async function expectRowGeometry(row: Locator, showProjectPath: boolean): Promise<void> {
  await browserExpect.poll(() => row.evaluate((element) => {
    const rowBounds = element.getBoundingClientRect();
    const summary = element.querySelector('[data-slot="sidebar-chat-summary"]')!;
    const lineBounds = [...summary.children].map(line => line.getBoundingClientRect());
    const lineGaps = lineBounds.slice(1).map((line, index) => line.top - lineBounds[index]!.bottom);
    const path = summary.querySelector('[data-slot="chat-project-path"]');
    const executor = summary.querySelector('[data-slot="chat-executor-pill"]');
    const agent = summary.querySelector('[data-slot="chat-agent-tags"]')?.firstElementChild;
    const topPadding = lineBounds[0]!.top - rowBounds.top;
    const bottomPadding = rowBounds.bottom - lineBounds.at(-1)!.bottom;
    return {
      hasPath: Boolean(path),
      linesFit: lineBounds.every(line => line.left >= rowBounds.left && line.right <= rowBounds.right + 1
        && line.top >= rowBounds.top && line.bottom <= rowBounds.bottom + 1),
      consistentLineSpacing: lineGaps.every(gap => Math.abs(gap - 4) < 1),
      compactDetailedPadding: summary.getAttribute('data-layout') !== 'detailed'
        || (topPadding >= 4 && topPadding <= 9 && bottomPadding >= 4 && bottomPadding <= 9),
      matchingPillHeight: !executor || Boolean(agent
        && Math.abs(executor.getBoundingClientRect().height - agent.getBoundingClientRect().height) < 1),
    };
  })).toEqual({
    hasPath: showProjectPath,
    linesFit: true,
    consistentLineSpacing: true,
    compactDetailedPadding: true,
    matchingPillHeight: true,
  });
}

test('the first direct row-menu press opens before release and selects on drag-release', async () => {
  await withChromiumFixture('sidebar-first-pointer-menu', async ({ page, integration }) => {
    const chatId = integration.newChatId();
    const turn = await integration.client.startDirectChat({ chatId, content: 'Synthetic row',
      projectPath: integration.executionDirs.project, agent: integration.directAgents.openAi });
    await integration.client.waitForTurnTerminal(chatId, turn.turnId);
    await page.goto(integration.garcon.baseUrl);
    const trigger = page.locator(`[data-sidebar-virtual-row="${chatId}"]`).getByRole('button', { name: 'Chat actions' });
    const menu = page.getByRole('menu');
    await browserExpect(trigger).toBeVisible();
    await browserExpect(menu).toHaveCount(0);
    const bounds = (await trigger.boundingBox())!;
    await page.mouse.move(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
    await page.mouse.down();
    try {
      const rename = menu.getByRole('menuitem', { name: 'Rename', exact: true });
      await browserExpect(rename).toBeVisible();
      await rename.hover();
    } finally {
      await page.mouse.up();
    }
    await browserExpect(page.getByRole('dialog', { name: 'Rename chat' })).toBeVisible();
  });
});

test('row-menu Escape returns focus to the same trigger after hovering from the composer', async () => {
  await withChromiumFixture('sidebar-row-menu-focus', async ({ page, integration }) => {
    const chatId = integration.newChatId();
    const turn = await integration.client.startDirectChat({ chatId, content: 'Synthetic row',
      projectPath: integration.executionDirs.project, agent: integration.directAgents.openAi });
    await integration.client.waitForTurnTerminal(chatId, turn.turnId);
    await page.addInitScript(seedLocalSettings, { sidebarSortMode: 'manual' });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const row = page.locator(`[data-sidebar-virtual-row="${chatId}"]`);
    const body = row.locator('[data-slot="sidebar-chat-summary"]');
    const trigger = row.getByRole('button', { name: 'Chat actions' });
    const originalTrigger = await trigger.elementHandle();
    const menu = page.getByRole('menu');
    const composer = page.locator('[data-composer] textarea');
    await composer.focus();
    await browserExpect(composer).toBeFocused();
    await body.hover();
    await browserExpect(menu).toHaveCount(0);
    await trigger.click();
    await browserExpect(page.getByRole('menu')).toBeVisible();
    await page.keyboard.press('ArrowDown');
    await browserExpect(menu.locator('[role="menuitem"]:focus')).toHaveCount(1);
    await page.keyboard.press('Escape');
    await browserExpect(menu).toBeHidden();
    await browserExpect(trigger).toBeFocused();
    expect(await originalTrigger.evaluate(element => element.isConnected && element === document.activeElement)).toBe(true);

    await page.keyboard.press('ArrowDown');
    await browserExpect(menu.getByRole('menuitem').first()).toBeFocused();
    await page.keyboard.press('Escape');
    await browserExpect(menu).toBeHidden();

    await body.click({ button: 'right' });
    await browserExpect(menu).toBeVisible();
    await browserExpect(menu.getByRole('menuitem', { name: 'Reorder chats' })).toHaveCount(0);
    await menu.getByRole('menuitem', { name: 'Select', exact: true }).click();
    await browserExpect(row.getByRole('checkbox')).toBeVisible();
    await browserExpect(trigger).toHaveCount(0);
  });
});

test('chats align with the innermost chevron and inherited groups only indent delegates', async () => {
  await withChromiumFixture('sidebar-inherited-groups', async ({ page, integration, assertNoBrowserErrors }) => {
    const { a, a1 } = await createSidebarDelegationFixture(integration);
    const snapshot = await integration.client.listChats();
    let differing = false;
    await page.route(url => url.pathname === '/api/v1/chats', async route => {
      const sessions = snapshot.sessions.filter(chat => chat.id === a || chat.id === a1).map((chat): ChatListEntry => ({
        ...chat,
        executorId: differing && chat.id === a1 ? '00000000-0000-4000-8000-000000000001' : 'local',
        projectPath: differing && chat.id === a1 ? '/synthetic/other' : chat.projectPath,
        isPinned: false,
        isArchived: differing && chat.id === a1,
        orderGroup: differing && chat.id === a1 ? 'archived' : 'normal',
        isUnread: differing && chat.id === a1,
      }));
      await route.fulfill({ json: parseChatListResponse(chatOnlyList(snapshot, sessions)) });
    });
    await page.addInitScript(seedLocalSettings, {
      sidebarSortMode: 'manual', sidebarNestDelegatedChats: true, sidebarSeparateArchivedBranches: false,
      collapseDelegatedChatsByDefault: false, sidebarHideIdleDelegatedChats: false,
      sidebarGroupingFields: ['executor', 'project', 'activity', 'status'].map(field => ({ field, enabled: true })),
    });
    for (const mixed of [false, true]) {
      differing = mixed;
      await page.goto(`${integration.garcon.baseUrl}/chat/${a}`);
      for (const width of [1440, 390]) {
        await page.setViewportSize({ width, height: 900 });
        await openSidebar(page);
        const parent = page.locator(`[data-sidebar-virtual-row="${a}"] .chat-item-root button`).first();
        const child = page.locator(`[data-sidebar-virtual-row="${a1}"] .chat-item-root button`).first();
        const childPaddingLeft = mixed ? 108 : 60;
        await browserExpect(parent).toHaveCSS('padding-left', '48px');
        await browserExpect(child).toHaveCSS('padding-left', `${childPaddingLeft}px`);
        await browserExpect(child).toHaveCSS('padding-right', '8px');
        const bounds = await child.boundingBox();
        const parentBounds = await parent.boundingBox();
        expect(bounds!.x).toBe(parentBounds!.x);
        expect(bounds!.width).toBe(parentBounds!.width);
        await expectRowGeometry(page.locator(`[data-sidebar-virtual-row="${a1}"]`), false);
        await expectAlignedWithGroup(parent);
        const guide = virtualItem(child).locator('[data-sidebar-tree-guides]');
        const incoming = guide.locator('[data-sidebar-tree-incoming]');
        await browserExpect(guide).toHaveCount(1);
        await browserExpect(guide).toHaveCSS('pointer-events', 'none');
        await browserExpect(guide).toHaveAttribute('aria-hidden', 'true');
        await browserExpect(incoming).toHaveAttribute('data-sidebar-tree-incoming', 'end');
        await browserExpect(incoming.locator('[data-sidebar-tree-arm]')).toHaveCSS('border-bottom-left-radius', '5px');
        const guideBounds = await guide.boundingBox();
        const incomingBounds = await incoming.boundingBox();
        expect(incomingBounds!.y).toBe(guideBounds!.y);
        if (mixed) {
          await expectAlignedWithGroup(child);
          await expectConnectedGroupRails(page);
        } else {
          const parentContent = parent.locator('[data-slot="sidebar-chat-summary"]');
          expect(incomingBounds!.x).toBe((await parentContent.boundingBox())!.x);
        }
        const artifacts = join(import.meta.dirname, '../../artifacts/chromium');
        await mkdir(artifacts, { recursive: true });
        await page.screenshot({ path: join(artifacts, `sidebar-inherited-${mixed ? 'mixed' : 'same'}-${width}.png`) });
      }
    }
    assertNoBrowserErrors();
  });
}, 120_000);

test('hidden inactive delegates do not add a redundant activity header', async () => {
  await withChromiumFixture('sidebar-listed-delegates', async ({ page, integration, assertNoBrowserErrors }) => {
    const { a, a1, b, b1 } = await createSidebarDelegationFixture(integration);
    const snapshot = await integration.client.listChats();
    const oldTime = Date.now() - 7 * 86_400_000;
    const old = chatIdFromTimestamp(oldTime, 0);
    const timestamp = new Date(oldTime).toISOString();
    const child = snapshot.sessions.find(chat => chat.id === a1)!;
    const sessions = [
      ...snapshot.sessions.map(chat => ({ ...chat, isUnread: chat.parentChatId !== null })),
      { ...child, id: old, parentChatId: b, title: 'Old task', isUnread: false,
        activity: { createdAt: timestamp, lastActivityAt: timestamp, lastReadAt: timestamp } },
    ];
    const response = parseChatListResponse(chatOnlyList(snapshot, sessions));
    await page.route('**/api/v1/chats', route => route.fulfill({ json: response }));
    await page.addInitScript(seedLocalSettings, {
      sidebarNestDelegatedChats: true, sidebarSortMode: 'manual', sidebarHideIdleDelegatedChats: true,
      sidebarIdleDelegateVisibility: 'unread', sidebarGroupingFields: [{ field: 'activity', enabled: true }],
    });
    await page.goto(`${integration.garcon.baseUrl}/chat/${a}`);
    const row = (id: string) => page.locator(`[data-sidebar-virtual-row="${id}"]`);
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      await openSidebar(page);
      await browserExpect(row(old)).toHaveCount(0);
      await browserExpect(page.locator('[data-sidebar-section-header]')).toHaveCount(1);
      await browserExpect(row(a1)).toHaveAttribute('data-sidebar-row-depth', '2');
      await browserExpect(row(b1)).toHaveAttribute('data-sidebar-row-depth', '2');
    }
    assertNoBrowserErrors();
  });
}, 120_000);

test('sidebar setup keeps its size across tabs and focus when Position disappears', async () => {
  await withChromiumFixture('sidebar-setup-tabs', async ({ page, integration, assertNoBrowserErrors }) => {
    const chatId = integration.newChatId();
    const turn = await integration.client.startDirectChat({ chatId, content: 'Synthetic row',
      projectPath: integration.executionDirs.project, agent: integration.directAgents.openAi });
    await integration.client.waitForTurnTerminal(chatId, turn.turnId);
    const desktop = { width: 1440, height: 900 };
    await page.setViewportSize(desktop);
    await page.goto(integration.garcon.baseUrl);
    const dialog = await openSidebarDisplay(page);
    const layout = dialog.getByRole('tab', { name: 'Layout' });
    const position = dialog.getByRole('tab', { name: 'Position' });
    await browserExpect(layout).toHaveAttribute('aria-selected', 'true');
    await page.evaluate(() => document.fonts.ready);
    const height = () => dialog.evaluate(element => element.getBoundingClientRect().height);
    const initialHeight = await height();
    await dialog.getByRole('switch', { name: 'Collapse delegated chat trees by default' }).check();
    await dialog.getByRole('switch', { name: 'Separate archived delegated chats' }).uncheck();
    expect(await height()).toBe(initialHeight);
    await dialog.getByRole('tab', { name: 'Grouping' }).click();
    for (const field of ['Project path', 'Activity', 'Executor', 'Status']) {
      await dialog.getByRole('button', { name: `Add ${field} grouping`, exact: true }).click();
      expect(await height()).toBe(initialHeight);
    }
    await browserExpect(dialog.getByRole('tab', { name: 'Grouping' })).toHaveAccessibleDescription('Project path, Activity, Executor, Status');
    await page.evaluate(() => document.documentElement.style.setProperty('--interface-font-scale', String(20 / 14)));
    const largeTextHeight = await height();
    await layout.click();
    expect(await height()).toBe(largeTextHeight);
    await position.click();
    await dialog.getByRole('radio', { name: 'Right' }).check();
    expect(await height()).toBe(largeTextHeight);
    await page.setViewportSize({ width: 390, height: 844 });
    await browserExpect(position).toHaveCount(0);
    await browserExpect(layout).toHaveAttribute('aria-selected', 'true');
    await page.setViewportSize({ width: 320, height: 568 });
    await dialog.evaluate(async element => {
      element.style.fontFamily = 'var(--font-choice-departure-mono)';
      await document.fonts.load('20px "Departure Mono"');
    });
    await browserExpect(dialog.getByRole('button', { name: 'Apply' })).toBeInViewport({ ratio: 1 });
    expect(await dialog.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    const path = dialog.getByRole('switch', { name: 'Show project path' });
    await path.focus();
    await page.setViewportSize(desktop);
    await browserExpect(position).toBeVisible();
    await browserExpect(path).toBeFocused();
    await browserExpect(layout).toHaveAttribute('aria-selected', 'true');
    assertNoBrowserErrors();
  });
});

test('archive separation preserves archived subtrees through dialog apply and reload', async () => {
  await withChromiumFixture('sidebar-archive-separation', async ({ page, integration, assertNoBrowserErrors }) => {
    const { a, a1, a2, b, b1 } = await createSidebarDelegationFixture(integration);
    await integration.client.toggleArchive(a1);
    await integration.client.toggleArchive(b);
    const before = await integration.client.listChats();
    await page.addInitScript(seedLocalSettings, {
      sidebarNestDelegatedChats: true,
      collapseDelegatedChatsByDefault: false,
      sidebarHideIdleDelegatedChats: false,
      sidebarGroupingFields: [],
      sidebarSortMode: 'manual',
    });
    await page.goto(`${integration.garcon.baseUrl}/chat/${a}`);
    const rowButton = (id: string) => page.locator(`[data-sidebar-virtual-row="${id}"] .chat-item-root button`).first();
    await page.setViewportSize({ width: 1440, height: 900 });
    await openSidebar(page);
    await browserExpect(rowButton(a1)).toHaveCSS('padding-left', '12px');
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      await openSidebar(page);
      for (const separate of [true, false]) {
        const dialog = await openSidebarDisplay(page);
        const separation = dialog.getByRole('switch', { name: 'Separate archived delegated chats', exact: true });
        await separation.setChecked(separate);
        await dialog.getByRole('switch', { name: 'Nest delegated chats', exact: true }).uncheck();
        await browserExpect(separation).toHaveCount(0);
        await dialog.getByRole('switch', { name: 'Nest delegated chats', exact: true }).check();
        await browserExpect(separation).toBeChecked({ checked: separate });
        await browserExpect(dialog.locator('[data-sidebar-tree-guides]')).toHaveCount(separate ? 3 : 4);
        await dialog.getByRole('button', { name: 'Apply', exact: true }).click();
        await browserExpect(rowButton(a1)).toHaveCSS('padding-left', separate ? '12px' : '24px');
        await browserExpect(rowButton(a2)).toHaveCSS('padding-left', '24px');
        await browserExpect(rowButton(b)).toHaveCSS('padding-left', '12px');
        await browserExpect(rowButton(b1)).toHaveCSS('padding-left', '24px');
      }
      const artifacts = join(import.meta.dirname, '../../artifacts/chromium');
      await mkdir(artifacts, { recursive: true });
      await page.screenshot({ path: join(artifacts, `sidebar-separated-archives-${width}.png`) });
    }
    await page.reload();
    await openSidebar(page);
    await browserExpect(rowButton(a1)).toHaveCSS('padding-left', '24px');
    await browserExpect(rowButton(b1)).toHaveCSS('padding-left', '24px');
    const after = await integration.client.listChats();
    const identities = (snapshot: typeof before) => snapshot.sessions.map(({ id, parentChatId, lineage, orderGroup }) => ({ id, parentChatId, lineage, orderGroup }));
    expect(identities(after)).toEqual(identities(before));
    await setDisplaySwitch(page, 'Separate archived delegated chats', true);
    await browserExpect(rowButton(a1)).toHaveCSS('padding-left', '12px');
    await integration.client.toggleArchive(a);
    await browserExpect(rowButton(a1)).toHaveCSS('padding-left', '24px');
    await browserExpect(rowButton(a2)).toHaveCSS('padding-left', '24px');
    await integration.client.toggleArchive(a);
    await browserExpect(rowButton(a1)).toHaveCSS('padding-left', '12px');
    await browserExpect(rowButton(a2)).toHaveCSS('padding-left', '24px');
    assertNoBrowserErrors();
  });
}, 120_000);

test('multi-line delegation arrows align with titles while single-line keeps tree guides', async () => {
  await withChromiumFixture('sidebar-delegation-layouts', async ({ page, integration, assertNoBrowserErrors }) => {
    const { a, a1 } = await createSidebarDelegationFixture(integration);
    await page.addInitScript(seedLocalSettings, {
      sidebarNestDelegatedChats: true,
      collapseDelegatedChatsByDefault: false,
      sidebarHideIdleDelegatedChats: false,
      sidebarGroupingFields: [],
      chatListFontSize: '16',
    });
    await page.goto(`${integration.garcon.baseUrl}/chat/${a}`);
    const child = page.locator(`[data-sidebar-virtual-row="${a1}"]`);
    const wrapper = virtualItem(child);
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      for (const label of ['Compact', 'Detailed', 'Single-line'] as const) {
        await openSidebar(page);
        await setChatItemLayout(page, label);
        const singleLine = label === 'Single-line';
        await browserExpect(wrapper.locator('[data-sidebar-tree-guides]')).toHaveCount(singleLine ? 1 : 0);
        const arrow = child.locator('[data-sidebar-delegation-arrow]');
        await browserExpect(arrow).toHaveCount(singleLine ? 0 : 1);
        await browserExpect(child.locator('[data-slot="chat-summary-header"]')).toHaveCSS('font-size', '16px');
        await browserExpect(child.locator('.chat-item-root button').first()).toHaveCSS('padding-left', singleLine ? '24px' : '12px');
        if (singleLine) {
          const rail = page.locator('[data-sidebar-tree-incoming="tee"]');
          await browserExpect(rail.locator('[data-sidebar-tree-arm]')).toHaveCSS('border-bottom-left-radius', '0px');
          const next = virtualItem(rail).locator('xpath=following-sibling::*[1]');
          const elbow = next.locator('[data-sidebar-tree-arm]');
          await browserExpect(elbow).toHaveCSS('border-bottom-left-radius', '5px');
          await expectConnectedRails(rail, elbow);
          continue;
        }
        await browserExpect(arrow).toHaveText('\u21b3');
        await browserExpect(arrow).toHaveAttribute('aria-hidden', 'true');
        await browserExpect(arrow).toHaveCSS('pointer-events', 'none');
        await browserExpect.poll(() => arrow.evaluate(element => {
          const bounds = element.getBoundingClientRect();
          const header = element.closest('[data-slot="chat-summary-header"]')!.getBoundingClientRect();
          const title = element.nextElementSibling!.getBoundingClientRect();
          const hit = document.elementFromPoint(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
          return {
            beforeTitle: bounds.right <= title.left,
            centered: Math.abs(bounds.y + bounds.height / 2 - header.y - header.height / 2) < 0.51,
            hitsRow: !element.contains(hit) && hit?.closest('[data-sidebar-virtual-row]') === element.closest('[data-sidebar-virtual-row]'),
          };
        })).toEqual({ beforeTitle: true, centered: true, hitsRow: true });
        if (width === 390 && label === 'Compact') {
          await child.locator('[data-slot="chat-summary-header"]').click({ modifiers: ['Control'] });
          const selection = child.getByRole('checkbox');
          await browserExpect(selection).toBeVisible();
          const checkboxBounds = await selection.locator(':scope > div').first().boundingBox();
          const arrowBounds = await arrow.boundingBox();
          expect(arrowBounds!.x).toBeGreaterThanOrEqual(checkboxBounds!.x + checkboxBounds!.width);
          await page.keyboard.press('Escape');
          await browserExpect(selection).toHaveCount(0);
        }
      }
    }
    assertNoBrowserErrors();
  });
}, 120_000);

test('More actions keeps manual reordering accessible on narrow screens', async () => {
  await withChromiumFixture('sidebar-reorder-menu', async ({ page, integration, assertNoBrowserErrors }) => {
    const { a } = await createSidebarDelegationFixture(integration);
    await page.addInitScript(seedLocalSettings, { sidebarSortMode: 'recent', interfaceFont: 'jetbrains-mono', interfaceFontSize: '20' });
    await page.setViewportSize({ width: 360, height: 800 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${a}`);
    await openSidebar(page);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    const choice = page.getByRole('menuitemcheckbox', { name: 'Sort by activity' });
    await browserExpect(choice).toBeChecked();
    await page.evaluate(() => document.fonts.ready);
    await browserExpect(choice).toBeInViewport({ ratio: 1 });
    await browserExpect(choice.locator('span > svg')).toBeInViewport({ ratio: 1 });
    await choice.click();
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await browserExpect(choice).not.toBeChecked();
    const reorder = page.getByRole('menuitem', { name: 'Reorder chats' });
    await browserExpect(reorder).toBeInViewport({ ratio: 1 });
    await reorder.click();
    await browserExpect(page.getByRole('menuitem', { name: 'By creation time' })).toBeInViewport({ ratio: 1 });
    await browserExpect(page.getByRole('menuitem', { name: 'By activity' })).toBeInViewport({ ratio: 1 });
    assertNoBrowserErrors();
  });
}, 120_000);

test('the nested sidebar keeps a failed delegate until it is read and deselected', async () => {
  await withChromiumFixture('sidebar-failed-delegate', async ({ page, integration, assertNoBrowserErrors }) => {
    const { a, a1 } = await createSidebarDelegationFixture(integration);
    await page.goto(`${integration.garcon.baseUrl}/chat/${a}`);
    const root = page.locator(`[data-sidebar-virtual-row="${a}"]`);
    const child = page.locator(`[data-sidebar-virtual-row="${a1}"]`);
    await browserExpect(root).toBeVisible();
    await browserExpect(child).toHaveCount(0);

    const content = 'Synthetic failing delegate turn';
    const held = integration.fakeProviders.openAi.holdNext({ lastUserText: content });
    const cursor = integration.client.markEvents();
    const turn = await integration.client.runDirectChat({
      chatId: a1, content, agent: integration.directAgents.openAi,
    });
    await held.received;
    await browserExpect(child.locator('[data-status="working"]')).toBeVisible();
    held.releaseStreamError('Synthetic failure');
    await integration.client.waitForTurnTerminal(a1, turn.turnId, { afterIndex: cursor });
    await browserExpect(child.locator('[data-status="error"]')).toBeVisible();
    await child.locator('[data-slot="chat-summary-header"]').click();
    await browserExpect.poll(async () =>
      (await integration.client.listChats()).sessions.find(chat => chat.id === a1)?.isUnread,
    ).toBe(false);
    await browserExpect(child).toBeVisible();
    await root.locator('[data-slot="chat-summary-header"]').click();
    await browserExpect(child).toHaveCount(0);
    assertNoBrowserErrors();
  });
}, 120_000);

test('an idle delegated chat read in another tab leaves the sidebar', async () => {
  await withChromiumFixture('sidebar-idle-delegate-read', async ({ page, context, integration, assertNoBrowserErrors }) => {
    const { a, a1, a2 } = await createSidebarDelegationFixture(integration);
    await page.addInitScript(seedLocalSettings, {
      sidebarNestDelegatedChats: true, sidebarHideIdleDelegatedChats: true,
    });
    await page.goto(`${integration.garcon.baseUrl}/chat/${a}`);
    const child = page.locator(`[data-sidebar-virtual-row="${a1}"]`);
    const sibling = page.locator(`[data-sidebar-virtual-row="${a2}"]`);
    await browserExpect(page.locator(`[data-sidebar-virtual-row="${a}"]`)).toBeVisible();
    await browserExpect(child).toHaveCount(0);
    await browserExpect(sibling).toHaveCount(0);
    const dialog = await openSidebarDisplay(page);
    const visibility = dialog.getByRole('combobox', { name: 'Show idle delegated chats' });
    await browserExpect(visibility).toHaveValue('unread-errors');
    await visibility.selectOption('unread');
    await dialog.getByRole('button', { name: 'Apply' }).click();
    await browserExpect(child).toBeVisible();
    await page.reload();
    await browserExpect(child.locator('[data-slot="sidebar-chat-unread-status"]')).toHaveCount(1);
    await browserExpect(sibling.locator('[data-slot="sidebar-chat-unread-status"]')).toHaveCount(1);
    const reader = await context.newPage();
    await reader.goto(`${integration.garcon.baseUrl}/chat/${a1}`);
    await browserExpect(child).toHaveCount(0, { timeout: 15_000 });
    await browserExpect(sibling).toBeVisible();
    await browserExpect(sibling.locator('[data-slot="sidebar-chat-unread-status"]')).toHaveCount(1);
    assertNoBrowserErrors();
  });
}, 120_000);

for (const executionBackend of ['local', 'remote-controller-dials'] as const) {
  test(`sidebar layouts extend the single-line header (${executionBackend})`, async () => {
    await withChromiumFixture(`sidebar-chat-layout-${executionBackend}`, async ({ page, integration, assertNoBrowserErrors }, phase) => {
      const chatIds: string[] = [];
      for (const title of ['Review a long synthetic release checklist title', 'Second layout chat']) {
        const chatId = integration.newChatId();
        const started = await integration.client.startDirectChat({
          chatId, projectPath: integration.executionDirs.project,
          content: 'Synthetic layout preview', agent: integration.directAgents.openAi,
        });
        await integration.client.waitForTurnTerminal(chatId, started.turnId);
        await integration.client.updateSessionName(chatId, title);
        chatIds.push(chatId);
      }
      await page.addInitScript(seedLocalSettings, { sidebarHideIdleDelegatedChats: false });
      await page.goto(`${integration.garcon.baseUrl}/chat/${chatIds[0]}`);
      await openSidebar(page);
      const row = page.locator(`[data-sidebar-virtual-row="${chatIds[0]}"]`);
      const summary = row.locator('[data-slot="sidebar-chat-summary"]');
      await browserExpect(summary).toHaveAttribute('data-layout', 'single-line');
      await browserExpect(row.locator('[data-slot="chat-project-path"]')).toHaveCount(0);

      for (const width of [1440, 390]) {
        phase(`checking layout geometry at ${width}px`);
        await page.setViewportSize({ width, height: 900 });
        await openSidebar(page);
        await setSidebarGrouping(page, width === 1440 ? 'No grouping' : 'Project');
        for (const [label, layout] of [
          ['Single-line', 'single-line'], ['Compact', 'compact'], ['Detailed', 'detailed'],
        ] as const) {
          await setChatItemLayout(page, label);
          await browserExpect(summary).toHaveAttribute('data-layout', layout);
          for (const showPath of [false, true]) {
            await setDisplaySwitch(page, 'Show project path', showPath);
            await expectRowGeometry(row, showPath);
            await browserExpect(virtualItem(row).locator('[data-sidebar-tree-guides]')).toHaveCount(0);
            const header = row.locator('[data-slot="chat-summary-header"]');
            await browserExpect(header.locator('[data-slot="sidebar-chat-timestamp-badge"]')).toHaveCount(1);
            const pillCount = executionBackend !== 'local' && layout !== 'single-line' && width === 1440 ? 1 : 0;
            await browserExpect(row.locator('[data-slot="chat-executor-pill"]')).toHaveCount(pillCount);
            if (pillCount) {
              await browserExpect(row.locator('[data-slot="chat-executor-pill"]')).toHaveText('Integration worker');
            }
            await browserExpect(row.locator('[data-slot="chat-preview"]')).toHaveCount(layout === 'detailed' ? 1 : 0);
          }
        }
        const artifacts = join(import.meta.dirname, '../../artifacts/chromium');
        await mkdir(artifacts, { recursive: true });
        await page.screenshot({
          path: join(artifacts, `shared-sidebar-${executionBackend}-${width}.png`),
        });
        const display = await openSidebarDisplay(page);
        await browserExpect(display.locator('[data-sidebar-display-preview]')).toBeVisible();
        await page.screenshot({
          path: join(artifacts, `sidebar-display-${executionBackend}-${width}.png`),
        });
        await display.getByRole('button', { name: 'Cancel', exact: true }).click();
        const menuTrigger = page.getByRole('button', { name: 'More actions', exact: true });
        await browserExpect(menuTrigger).toBeFocused();
        for (const action of ['Apply', 'Close', 'Escape']) {
          const dialog = await openSidebarDisplay(page);
          await dialog.getByRole('tab', { name: 'Grouping', exact: true }).focus();
          if (action === 'Escape') await page.keyboard.press('Escape');
          else await dialog.getByRole('button', { name: action, exact: true }).click();
          await browserExpect(dialog).toHaveCount(0);
          await browserExpect(menuTrigger).toBeFocused();
        }
      }

      phase('restoring persisted layout and path visibility');
      await page.reload();
      await openSidebar(page);
      await browserExpect(summary).toHaveAttribute('data-layout', 'detailed');
      await expectRowGeometry(row, true);

      phase('checking detailed row geometry in compact density');
      await page.getByRole('button', { name: 'More actions', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
      const settingsDialog = page.getByRole('dialog', { name: 'Settings' });
      await settingsDialog.getByRole('tab', { name: 'Appearance', exact: true }).click();
      await settingsDialog
        .getByRole('combobox', { name: 'Display density', exact: true })
        .selectOption('compact');
      await settingsDialog.getByRole('button', { name: 'Close', exact: true }).click();
      await browserExpect(settingsDialog).toHaveCount(0);
      await expectRowGeometry(row, true);
      await page.getByRole('button', { name: 'More actions', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
      await settingsDialog.getByRole('tab', { name: 'Appearance', exact: true }).click();
      await settingsDialog
        .getByRole('combobox', { name: 'Display density', exact: true })
        .selectOption('default');
      await settingsDialog.getByRole('button', { name: 'Close', exact: true }).click();
      await browserExpect(settingsDialog).toHaveCount(0);

      phase('switching chats without remounting the composer');
      await page.setViewportSize({ width: 1440, height: 900 });
      await openSidebar(page);
      const composer = page.locator('[data-composer] textarea');
      await browserExpect(composer).toBeVisible();
      await composer.evaluate(element => element.setAttribute('data-layout-test-editor', 'true'));
      const initialTop = (await composer.boundingBox())!.y;
      for (const id of [chatIds[1], chatIds[0], chatIds[1], chatIds[0]]) {
        await page.locator(`[data-sidebar-virtual-row="${id}"] [data-slot="chat-summary-header"]`).click();
      }
      await browserExpect(composer).toHaveAttribute('data-layout-test-editor', 'true');
      await browserExpect.poll(async () => Math.abs((await composer.boundingBox())!.y - initialTop)).toBeLessThan(1);
      await browserExpect(composer).toBeFocused();
      expect(await page.locator('[data-slot="chat-summary-header"]').count()).toBeGreaterThan(0);
      assertNoBrowserErrors();
    }, undefined, { executionBackend });
  }, 120_000);
}
