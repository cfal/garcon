import { expect, test } from 'bun:test';
import type { ExecutionGhResults } from '../../../contract/git-execution.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

test('keeps the mobile shell full height across non-keyboard viewport discrepancies and resume', async () => {
  await withChromiumFixture('mobile-viewport-resume', async (fixture) => {
    const { page, context, integration } = fixture;
    await page.setViewportSize({ width: 390, height: 800 });
    await context.addInitScript(() => {
      Object.defineProperties(window.visualViewport!, {
        height: { configurable: true, value: 756 },
        offsetTop: { configurable: true, value: 0 },
      });
    });
    await page.goto(integration.garcon.baseUrl, { waitUntil: 'domcontentloaded' });
    const shell = page.locator('.mobile-shell');
    const navigation = page.getByRole('navigation', { name: 'Workspace navigation' });
    const menu = page.locator('[data-mobile-current-chat-menu]').getByRole('button');

    async function assertFullHeight() {
      await navigation.waitFor({ state: 'visible' });
      await page.waitForFunction(() =>
        document.querySelector('.mobile-shell')?.getBoundingClientRect().height === 800,
      );
      const bounds = await shell.boundingBox();
      expect(bounds!.y).toBe(0);
      expect(bounds!.height).toBe(800);
      const tabs = await navigation.boundingBox();
      expect(tabs!.y + tabs!.height).toBe(800);
      const headerControl = await menu.boundingBox();
      expect(headerControl!.y).toBeGreaterThanOrEqual(0);
      expect(headerControl!.y + headerControl!.height).toBeLessThan(tabs!.y);
      await menu.click();
      await page.getByRole('menuitem', { name: 'Open Chat Map', exact: true }).click();
      await page.locator('[data-chat-map-panel]').waitFor({ state: 'visible' });
      await page.getByRole('button', { name: 'Close view', exact: true }).click();
      await navigation.waitFor({ state: 'visible' });
    }

    await assertFullHeight();
    await page.evaluate(() => {
      Object.defineProperties(window.visualViewport!, {
        height: { configurable: true, value: 500 },
        offsetTop: { configurable: true, value: 120 },
      });
      window.visualViewport!.dispatchEvent(new Event('resize'));
    });
    await navigation.waitFor({ state: 'detached' });
    const keyboardBounds = await shell.boundingBox();
    expect(keyboardBounds!.y).toBe(120);
    expect(keyboardBounds!.height).toBe(500);

    await page.evaluate(() => {
      Object.defineProperties(window.visualViewport!, {
        height: { configurable: true, value: 756 },
        offsetTop: { configurable: true, value: 0 },
      });
      window.dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true }));
    });
    await assertFullHeight();
    await page.reload({ waitUntil: 'domcontentloaded' });
    await assertFullHeight();
    fixture.assertNoBrowserErrors();
  });
}, 120_000);

test('keeps primary mobile tabs compact and opens secondary views from the chat menu', async () => {
  await withChromiumFixture('mobile-workspace-navigation', async (fixture, markPhase) => {
    const { page, integration } = fixture;
    const chatId = integration.newChatId();
    const started = await integration.client.startDirectChat({
      chatId,
      content: 'mobile navigation',
      projectPath: integration.dirs.project,
      agent: integration.directAgents.openAi,
    });
    await integration.client.waitForTurnTerminal(chatId, started.turnId);
    const scope = { executorId: 'local', instanceId: 'mobile-navigation-instance' };
    const status = {
      ...scope, available: true, authenticated: true, reason: 'authenticated',
      login: 'integration-user', host: 'github.com',
    } satisfies ExecutionGhResults['getStatus'];
    const repo = { nameWithOwner: 'integration-user/mobile', url: 'https://github.com/integration-user/mobile' };
    const pull = {
      number: 42, title: 'Keep mobile tabs compact', state: 'open', isDraft: false,
      author: 'integration-author', authorAssociation: 'member', authorIsBot: false, authoredByViewer: false,
      headRefName: 'compact-tabs', baseRefName: 'main', headRefOid: 'a'.repeat(40), isCrossRepository: false,
      additions: 8, deletions: 3, changedFiles: 1, labels: ['mobile'], url: `${repo.url}/pull/42`,
      createdAt: '2026-01-01T12:00:00Z', updatedAt: '2026-01-02T12:00:00Z',
      reviewDecision: 'review_required', reviewRequest: 'me', checksState: 'passing',
    } satisfies ExecutionGhResults['listPullRequests']['pulls'][number];
    const list = {
      ...scope, repo, viewerLogin: status.login, pulls: [pull],
    } satisfies ExecutionGhResults['listPullRequests'];
    await page.route('**/api/v1/gh/status?executorId=local', route => route.fulfill({ json: status }));
    await page.route('**/api/v1/gh/pull-requests?**', route => {
      const request = route.request();
      expect(request.method()).toBe('GET');
      expect(Object.fromEntries(new URL(request.url()).searchParams)).toMatchObject({
        executorId: scope.executorId, project: integration.dirs.project,
      });
      return route.fulfill({ json: list });
    });
    await page.setViewportSize({ width: 320, height: 844 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`, { waitUntil: 'domcontentloaded' });
    const navigation = page.getByRole('navigation', { name: 'Workspace navigation' });
    await navigation.getByRole('button', { name: 'Chat', exact: true }).waitFor();
    const tabLabels = async () =>
      (await navigation.getByRole('button').allTextContents()).map((label) => label.trim());
    expect(await tabLabels()).toEqual(['Menu', 'Chat', 'Git', 'Files']);

    markPhase('adding extra destinations from Appearance settings');
    await navigation.getByRole('button', { name: 'Menu', exact: true }).click();
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('tab', { name: 'Appearance', exact: true }).click();
    const extras = settings.getByRole('region', { name: 'Mobile navigation bar' });
    for (const name of ['Terminal', 'Workflows', 'Browser']) {
      await extras.getByRole('switch', { name, exact: true }).click();
    }
    await page.keyboard.press('Escape');
    await settings.waitFor({ state: 'detached' });
    const drawer = page.getByRole('dialog', { name: 'Chats', exact: true });
    await drawer.waitFor({ state: 'visible' });
    await page.keyboard.press('Escape');
    await drawer.waitFor({ state: 'detached' });
    const expectedTabs = ['Menu', 'Chat', 'Git', 'Files', 'Terminal', 'Workflows', 'Browser'];
    await navigation.getByRole('button', { name: 'Terminal', exact: true }).waitFor();
    expect(await tabLabels()).toEqual(expectedTabs);

    for (const width of [320, 390]) {
      markPhase(`checking navigation containment at ${width}px`);
      await page.setViewportSize({ width, height: 844 });
      const clipped = await navigation.evaluate((nav) => {
        const bounds = nav.getBoundingClientRect();
        return Array.from(nav.querySelectorAll('button'))
          .filter((button) => {
            const rect = button.getBoundingClientRect();
            const range = document.createRange();
            range.selectNodeContents(button.querySelector('span')!);
            const text = range.getBoundingClientRect();
            return rect.left < Math.max(0, bounds.left) ||
              rect.right > Math.min(window.innerWidth, bounds.right) ||
              text.left < rect.left || text.right > rect.right;
          })
          .map((button) => button.textContent?.trim());
      });
      expect(clipped).toEqual([]);
    }

    for (const width of [320, 390]) {
      await page.setViewportSize({ width, height: 844 });
      for (const [label, kind, selector] of [
        ['Open Chat Map', 'chat-map', '[data-chat-map-panel]'],
        ['Open Canvas', 'chat-canvas', '[data-canvas-panel]'],
        ['Open PRs', 'pull-requests', '[data-pr-panel]'],
      ]) {
        markPhase(`opening and closing ${kind} at ${width}px`);
        for (const exit of ['Back', 'Close view']) {
          await page.locator('[data-mobile-current-chat-menu]').getByRole('button').click();
          await page.getByRole('menuitem', { name: label, exact: true }).click();
          const panel = page.locator(`[data-workspace-surface-id="singleton:${kind}"]`);
          await panel.locator(selector).waitFor({ state: 'visible' });
          if (kind === 'pull-requests') {
            const row = panel.locator(`[data-pr-inbox-row$="#${pull.number}"]`);
            await row.getByText(pull.title, { exact: true }).waitFor({ state: 'visible' });
          }
          expect(await navigation.count()).toBe(0);
          const close = panel.getByRole('button', { name: 'Close view', exact: true });
          const bounds = await close.boundingBox();
          expect(bounds).not.toBeNull();
          expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(width);
          await panel.getByRole('button', { name: exit, exact: true }).click();
          await navigation.waitFor({ state: 'visible' });
          expect(await navigation.getByRole('button').count()).toBe(expectedTabs.length);
          if (exit === 'Close view') expect(await panel.count()).toBe(0);
        }
      }
    }

    await page.setViewportSize({ width: 1440, height: 900 });
    await navigation.waitFor({ state: 'detached' });
    expect(await page.locator('[data-mobile-current-chat-menu]').count()).toBe(0);
    fixture.assertNoBrowserErrors();
  });
}, 120_000);

test('opens a terminal from the mobile chat menu and keeps its tab while it is running', async () => {
  await withChromiumFixture('mobile-terminal-navigation', async (fixture, markPhase) => {
    const { page, integration } = fixture;
    const chatId = integration.newChatId();
    const started = await integration.client.startDirectChat({
      chatId,
      content: 'mobile terminal',
      projectPath: integration.dirs.project,
      agent: integration.directAgents.openAi,
    });
    await integration.client.waitForTurnTerminal(chatId, started.turnId);
    await page.setViewportSize({ width: 320, height: 844 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`, { waitUntil: 'domcontentloaded' });
    const navigation = page.getByRole('navigation', { name: 'Workspace navigation' });
    const chatTab = navigation.getByRole('button', { name: 'Chat', exact: true });
    const terminalTab = navigation.getByRole('button', { name: 'Terminal', exact: true });
    const chatMenu = page.locator('[data-mobile-current-chat-menu]').getByRole('button');
    const terminal = page.locator('[data-workspace-surface-id^="terminal:"]').filter({ visible: true });
    const openFromMenu = async () => {
      await chatMenu.click();
      await page.getByRole('menuitem', { name: 'Open Terminal', exact: true }).click();
      await terminal.waitFor();
    };
    await chatTab.waitFor();
    expect(await terminalTab.count()).toBe(0);

    markPhase('starting a terminal from the chat menu');
    await openFromMenu();
    await terminalTab.waitFor();
    expect(await terminalTab.getAttribute('aria-current')).toBe('page');
    const surfaceId = await terminal.getAttribute('data-workspace-surface-id');
    await terminal.getByRole('status', { name: 'Attached', exact: true }).waitFor();
    await terminal.locator('.xterm-helper-textarea').focus();
    await page.keyboard.type('echo mobile-$((40+2))');
    await page.keyboard.press('Enter');
    await terminal.locator('.xterm-rows').getByText('mobile-42').first().waitFor();

    markPhase('returning to the same terminal from its tab and from the menu');
    await chatTab.click();
    await chatMenu.waitFor();
    await terminalTab.click();
    await terminal.waitFor();
    expect(await terminal.getAttribute('data-workspace-surface-id')).toBe(surfaceId);
    await chatTab.click();
    await openFromMenu();
    expect(await terminal.getAttribute('data-workspace-surface-id')).toBe(surfaceId);

    markPhase('restoring the tab after a reload');
    await page.reload({ waitUntil: 'domcontentloaded' });
    await terminalTab.waitFor();

    markPhase('keeping the tab after leaving a running terminal');
    await terminalTab.click();
    await terminal.getByRole('button', { name: 'Exit terminal', exact: true }).click();
    await chatMenu.waitFor();
    await terminalTab.click();
    await terminal.waitFor();
    expect(await terminal.getAttribute('data-workspace-surface-id')).toBe(surfaceId);

    markPhase('removing the tab when the terminal is terminated');
    await terminal.getByRole('button', { name: 'View actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Terminate', exact: true }).click();
    await page.getByRole('button', { name: 'Terminate', exact: true }).click();
    await terminalTab.waitFor({ state: 'detached' });
    await chatTab.waitFor();
    fixture.assertNoBrowserErrors();
  });
}, 120_000);

test('finds terminals that another browser started', async () => {
  await withChromiumFixture('mobile-terminal-discovery', async (fixture, markPhase) => {
    const { page, context, integration } = fixture;
    const chatId = integration.newChatId();
    const started = await integration.client.startDirectChat({
      chatId,
      content: 'shared terminal',
      projectPath: integration.dirs.project,
      agent: integration.directAgents.openAi,
    });
    await integration.client.waitForTurnTerminal(chatId, started.turnId);
    const other = await context.newPage();
    const views = [page, other].map((target) => {
      const navigation = target.getByRole('navigation', { name: 'Workspace navigation' });
      return {
        target,
        chatTab: navigation.getByRole('button', { name: 'Chat', exact: true }),
        terminalTab: navigation.getByRole('button', { name: 'Terminal', exact: true }),
        terminal: target.locator('[data-workspace-surface-id^="terminal:"]').filter({ visible: true }),
        async openFromMenu() {
          await target.locator('[data-mobile-current-chat-menu]').getByRole('button').click();
          await target.getByRole('menuitem', { name: 'Open Terminal', exact: true }).click();
          await this.terminal.waitFor();
          return this.terminal.getAttribute('data-workspace-surface-id');
        },
      };
    });
    const [phone, desktop] = views;
    for (const { target, chatTab } of views) {
      const listed = target.waitForResponse((response) =>
        response.request().method() === 'GET' && new URL(response.url()).pathname.endsWith('/terminals'));
      await target.setViewportSize({ width: 390, height: 844 });
      await target.goto(`${integration.garcon.baseUrl}/chat/${chatId}`, { waitUntil: 'domcontentloaded' });
      await chatTab.waitFor();
      await listed;
    }

    markPhase('reusing the terminal of the other browser from the chat menu');
    const first = await desktop!.openFromMenu();
    expect(await phone!.terminalTab.count()).toBe(0);
    expect(await phone!.openFromMenu()).toBe(first);

    markPhase('ending the shared terminal');
    await phone!.terminal.getByRole('button', { name: 'View actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Terminate', exact: true }).click();
    await page.getByRole('button', { name: 'Terminate', exact: true }).click();
    for (const { terminalTab, chatTab } of views) {
      await terminalTab.waitFor({ state: 'detached' });
      await chatTab.waitFor();
    }

    markPhase('showing the tab when the browser returns to the foreground');
    await desktop!.openFromMenu();
    expect(await phone!.terminalTab.count()).toBe(0);
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await phone!.terminalTab.waitFor();
    fixture.assertNoBrowserErrors();
  });
}, 120_000);

test('keeps mobile workspace commands reachable before selecting a chat', async () => {
  await withChromiumFixture('mobile-workspace-navigation-empty', async ({ page, integration }) => {
    await page.setViewportSize({ width: 320, height: 844 });
    await page.goto(integration.garcon.baseUrl, { waitUntil: 'domcontentloaded' });
    const navigation = page.getByRole('navigation', { name: 'Workspace navigation' });
    for (const [label, selector] of [
      ['Open Chat Map', '[data-chat-map-panel]'],
      ['Open Canvas', '[data-canvas-panel]'],
    ]) {
      await page.locator('[data-mobile-current-chat-menu]').getByRole('button').click();
      expect(await page.locator('[data-composer-shell]').isVisible()).toBe(false);
      expect(await page.getByRole('menuitem', { name: 'Share', exact: true }).count()).toBe(0);
      await page.getByRole('menuitem', { name: label, exact: true }).click();
      await page.locator(selector).waitFor({ state: 'visible' });
      await page.getByRole('button', { name: 'Close view', exact: true }).click();
      await navigation.waitFor({ state: 'visible' });
      expect(await page.locator('[data-composer-shell]').isVisible()).toBe(false);
    }
    await page.getByRole('button', { name: 'New Chat', exact: true }).click();
    await page.getByRole('textbox', { name: 'Project Path', exact: true }).waitFor();
  });
}, 120_000);
