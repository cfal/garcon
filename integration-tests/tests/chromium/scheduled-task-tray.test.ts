import { test } from 'bun:test';
import { expect, type Locator } from 'playwright/test';
import { setTypography } from '../../support/typography.js';
import { canonicalWorkspaceSnapshot } from '../../../web/src/lib/workspace/canonical-layout.js';
import { serializeWorkspaceLayout } from '../../../web/src/lib/workspace/layout-schema.js';
import { reduceWorkspaceLayout } from '../../../web/src/lib/workspace/workspace-layout.svelte.js';
import { type ChromiumFixture, withChromiumFixture } from '../../support/chromium-fixture.js';
import { initializeFixtureRepository } from '../../support/git-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';

async function expectTrayFits(tray: Locator) {
  await expect.poll(() => tray.evaluate(element => {
    const bounds = element.getBoundingClientRect();
    const style = getComputedStyle(element);
    const left = bounds.left + parseFloat(style.paddingLeft) + parseFloat(style.borderLeftWidth);
    const right = bounds.right - parseFloat(style.paddingRight) - parseFloat(style.borderRightWidth);
    const spinner = element.querySelector('[data-slot="loading-status-spinner"]');
    const start = spinner && !spinner.closest('.sr-only') ? spinner.getBoundingClientRect().right : left;
    const buttons = [...element.querySelectorAll('button')].map(button => button.getBoundingClientRect())
      .filter(box => box.width > 0);
    return element.scrollWidth <= element.clientWidth && buttons.length > 0 &&
      buttons.every((box, index) => box.height === 32 && box.width >= 32 && box.right <= right &&
        box.top === buttons[0]!.top && box.left >= (buttons[index - 1]?.right ?? start));
  })).toBe(true);
  await expect(tray.locator('[data-scheduled-tasks-trigger]')).toBeVisible();
}

function buttonStyle(button: Locator) {
  return button.evaluate(element => {
    const style = getComputedStyle(element);
    return [style.borderTopColor, style.backgroundColor, style.borderRadius];
  });
}

async function checkTrayResize(
  { page, integration }: ChromiumFixture,
  panel: Locator,
  chatId: string,
  phase: (name: string) => void,
) {
  const tray = panel.locator('[data-composer-status-bar]');
  phase('compacting both pickers, branching from overflow and restoring focus on resize');
  const resize = (width: number) => panel.evaluate(async (element, size) => {
    element.style.width = size ? size + 'px' : '';
    await new Promise(requestAnimationFrame);
    await new Promise(requestAnimationFrame);
  }, width);
  const branch = tray.getByRole('button', { name: /current ref/ });
  await page.mouse.move(0, 0);
  const [taskStyle, agentStyle, commitStyle] = await Promise.all([
    buttonStyle(tray.getByRole('button', { name: 'Scheduled tasks' })),
    buttonStyle(tray.locator('[data-agents-trigger]')),
    buttonStyle(tray.locator('[data-git-summary-button] button')),
  ]);
  expect(taskStyle).toEqual(commitStyle);
  expect(agentStyle).toEqual(commitStyle);

  await branch.focus();
  await resize(200);
  await expect(tray).toHaveCSS('padding-left', '12px');
  const more = tray.getByRole('button', { name: 'More tray actions' });
  const branchItem = page.getByRole('menuitem', { name: /current ref/ });
  await expect(more).toBeFocused();
  await more.press('Enter');
  await branchItem.click();
  const search = page.getByRole('combobox', { name: 'Find a ref' });
  await expect(search).toBeFocused();
  await search.press('Escape');
  await expect(more).toBeFocused();
  await more.press('Enter');
  await branchItem.click();
  await page.getByRole('option', { selected: true }).click();
  await expect(more).toBeFocused();
  await more.press('Enter');
  await branchItem.focus();
  await resize(0);
  await expect(branch).toBeFocused();
  await expect(more).toHaveCount(0);

  await resize(140);
  await expect(tray).toHaveCSS('padding-left', '8px');
  await more.click();
  const commit = page.getByRole('menuitem', { name: /Commit/ });
  await expect(commit).not.toContainText(/[+-]0/);
  await page.getByRole('menuitem', { name: /Agents/ }).click();
  const agentsInput = page.getByRole('combobox', { name: 'Search agents' });
  await expect(agentsInput).toBeFocused();
  await resize(0);
  const agents = tray.getByRole('button', { name: 'Agents' });
  await expect(agents).toBeVisible();
  await agentsInput.press('Escape');
  await expect(agents).toBeFocused();

  for (const width of [240, 320, 375, 390]) {
    await resize(width);
    await expectTrayFits(tray);
  }

  phase('fitting compact targets and processing controls with enlarged text');
  await setTypography(page, { interfaceFontSize: '20' });
  await page.evaluate(() => { document.documentElement.style.fontSize = '32px'; });
  await resize(280);
  await expect(branch).toHaveCSS('width', '32px');
  await expectTrayFits(tray);
  await page.evaluate(() => document.documentElement.style.removeProperty('font-size'));

  const held = integration.fakeProviders.openAi.holdNext({ lastUserText: 'Hold tray open' });
  try {
    await integration.client.runDirectChat({ chatId, content: 'Hold tray open', agent: integration.directAgents.openAi });
    await held.received;
    const stop = tray.getByRole('button', { name: 'Stop', exact: true });
    await expect(stop).toBeVisible();
    const spinner = tray.locator('[data-slot="loading-status-spinner"]');
    await expect(spinner).toHaveCount(1);
    for (const [width, hideSpinner] of [
      [140, true], [145.484375, true], [175, true], [209, false], [240, false], [320, false],
    ] as const) {
      await resize(width);
      const hidden = await spinner.evaluate(element => !!element.closest('.sr-only'));
      expect(hidden).toBe(hideSpinner);
      await expectTrayFits(tray);
      await expect(stop).toBeVisible();
    }
  } finally {
    held.releaseEcho();
  }
  await expect(tray).toHaveAttribute('data-composer-status-bar', 'idle');
  await resize(0);
  await setTypography(page, { interfaceFontSize: 'default' });
}

for (const executionBackend of ['local', 'remote-controller-dials', 'remote-executor-dials'] as const) {
  test(`scheduled tasks belong to the originating tray (${executionBackend})`, async () => {
    await withChromiumFixture(`scheduled-task-tray-${executionBackend}`, async (fixture, phase) => {
      const { page, integration, assertNoBrowserErrors } = fixture;
      const { client } = integration;
      const projectPath = integration.executionDirs.project;
      await initializeFixtureRepository(projectPath);
      const leftId = integration.newChatId();
      const rightId = integration.newChatId();
      for (const chatId of [leftId, rightId]) {
        const turn = await client.startDirectChat({
          chatId, projectPath, agent: integration.directAgents.openAi, content: 'Synthetic tray target',
        });
        await client.waitForTurnTerminal(chatId, turn.turnId);
      }
      await client.put('/api/v1/chats/parent', { chatId: leftId, parentChatId: rightId });
      const layout = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
        { type: 'close-window', windowId: 'window-files' },
        { type: 'set-window-chat', windowId: 'window-main', chatId: leftId },
        { type: 'open-chat-in-new-window', chatId: rightId, targetWindowId: 'window-main',
          edge: 'right', newWindowId: 'window-right', partitionId: 'partition-scheduled-tray' },
      ]);
      await page.addInitScript(snapshot => localStorage.setItem('workspace_layout_v2', JSON.stringify(snapshot)),
        serializeWorkspaceLayout(layout));
      await page.goto(integration.garcon.baseUrl + '/api/v1/auth/status');
      await page.evaluate(seedLocalSettings, { composerStatusBarAlwaysShowScheduledTasks: true });
      const reads: string[] = [];
      page.on('request', request => {
        const path = new URL(request.url()).pathname;
        if (request.method() === 'GET' && path.startsWith('/api/v1/scheduled-prompts')) reads.push(path);
      });
      await page.goto(integration.garcon.baseUrl);
      const left = page.locator('[data-conversation-panel="chat-view:window-main"]');
      const right = page.locator('[data-conversation-panel="chat-view:window-right"]');
      const tray = right.locator('[data-composer-status-bar]');
      const tasks = tray.getByRole('button', { name: 'Scheduled tasks' });
      const overview = page.getByRole('dialog', { name: 'Scheduled Prompts', exact: true });
      const edit = page.getByRole('dialog', { name: 'Edit Scheduled Prompt' });
      await left.locator('[data-chat-scroll-viewport]').click();
      await expect(left).toHaveAttribute('data-conversation-panel-command-owner', 'true');
      await expect(right).not.toHaveAttribute('data-conversation-panel-command-owner', 'true');
      await expect(left.locator('[data-composer-status-bar]')).toHaveCSS('height', '58px');
      await expect(tray).toHaveCSS('height', '46px');

      await expect.poll(() => reads).toEqual(['/api/v1/scheduled-prompts/summary']);
      phase('creating a task in an empty split without opening the overview');
      await tasks.click();
      await expect(page.getByText('No tasks scheduled for this chat')).toBeVisible();
      expect(reads).toEqual(['/api/v1/scheduled-prompts/summary', '/api/v1/scheduled-prompts/details']);
      await page.getByRole('button', { name: 'Create new task' }).click();
      const create = page.getByRole('dialog', { name: 'Add Scheduled Prompt' });
      await create.getByRole('textbox', { name: 'Prompt', exact: true }).press('Control+a');
      await create.getByRole('textbox', { name: 'Prompt', exact: true }).pressSequentially('Synthetic reminder');
      await create.getByRole('button', { name: 'Save' }).click();
      await expect(edit).toBeVisible();
      await edit.getByRole('button', { name: 'Close', exact: true }).click();
      await expect(edit).toHaveCount(0);
      await expect(overview).toHaveCount(0);
      await expect(tasks).toBeFocused();
      const saved = (await client.getScheduledPrompts()).prompts;
      expect(saved).toHaveLength(1);
      expect(saved[0]?.target).toMatchObject({ type: 'existing-chat', chatId: rightId });
      await expect(left.locator('[data-scheduled-tasks-trigger]')).toHaveAccessibleDescription(/0 total/);
      await expect(tasks).toHaveAccessibleDescription(/1 enabled/);

      if (executionBackend === 'local') {
        await checkTrayResize(fixture, right, rightId, phase);
      }

      phase('pausing and resuming independently of the unsaved draft');
      await tasks.click();
      await page.getByRole('option', { name: /Synthetic reminder/ }).click();
      const prompt = edit.getByRole('textbox', { name: 'Prompt', exact: true });
      await prompt.press('Control+a');
      await prompt.pressSequentially('Changed draft');
      const toggle = edit.getByRole('switch', { name: /Scheduled prompt enabled/ });
      await toggle.click();
      await expect(toggle).not.toBeChecked();
      expect((await client.getScheduledPrompts()).prompts[0]).toMatchObject({ enabled: false, prompt: 'Synthetic reminder' });
      await expect(prompt).toHaveText('Changed draft');
      await toggle.click();
      await expect(toggle).toBeChecked();
      await edit.getByRole('button', { name: 'Save' }).click();
      await expect(edit.getByRole('button', { name: 'Save', exact: true })).toBeDisabled();
      await edit.getByRole('button', { name: 'Close', exact: true }).click();
      await expect(edit).toHaveCount(0);
      expect((await client.getScheduledPrompts()).prompts[0]).toMatchObject({ enabled: true, prompt: 'Changed draft' });

      phase('discovering the saved task with default visibility and deleting it');
      await page.evaluate(seedLocalSettings, { composerStatusBarAlwaysShowScheduledTasks: false });
      reads.length = 0;
      await page.reload();
      await expect(tasks).toHaveAccessibleDescription(/1 enabled/);
      const toggleExternally = async (enabled: boolean) => {
        const { prompts, revision } = await client.getScheduledPrompts();
        await client.put('/api/v1/scheduled-prompts/enabled', {
          id: prompts[0]!.id, expectedRevision: revision, enabled,
        });
      };
      await toggleExternally(false);
      await expect(tasks).toHaveAccessibleDescription(/1 paused/);
      expect(reads).toEqual(['/api/v1/scheduled-prompts/summary', '/api/v1/scheduled-prompts/summary']);
      await tasks.click();
      await expect(page.getByRole('combobox', { name: 'Search scheduled tasks' })).toBeFocused();
      await expect(page.getByRole('option', { name: /Changed draft/ })).toContainText('Paused');
      await toggleExternally(true);
      await expect(tasks).toHaveAccessibleDescription(/1 enabled/);
      await expect(page.getByRole('option', { name: /Changed draft/ })).not.toContainText('Paused');
      expect(reads.slice(2)).toEqual(['/api/v1/scheduled-prompts/details', '/api/v1/scheduled-prompts/details']);
      await expect(left.locator('[data-scheduled-tasks-trigger]')).toHaveCount(0);
      await page.getByRole('option', { name: /Changed draft/ }).click();
      await edit.getByRole('button', { name: 'Remove prompt' }).click();
      const remove = page.getByRole('dialog', { name: 'Remove Scheduled Prompt' });
      await remove.getByRole('button', { name: 'Remove prompt' }).click();
      await expect(remove).toHaveCount(0);
      await expect(edit).toHaveCount(0);
      await expect(tasks).toHaveCount(0);
      await expect.poll(() => right.evaluate(panel => panel.contains(document.activeElement))).toBe(true);
      await expect(overview).toHaveCount(0);
      expect((await client.getScheduledPrompts()).prompts).toHaveLength(0);
      assertNoBrowserErrors();
    }, undefined, { executionBackend, projectRoots: 'separate' });
  }, 120_000);
}
