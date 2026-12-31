import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

const MINUTE_MS = 60_000;
const RUN_TIMEOUT_MS = 90_000;

function nextRunAtWithBoundaryBuffer(now = Date.now()): string {
  let nextRunAt = Math.floor(now / MINUTE_MS) * MINUTE_MS + MINUTE_MS;
  if (nextRunAt - now < 10_000) nextRunAt += MINUTE_MS;
  return new Date(nextRunAt).toISOString();
}

test('scheduled prompts preview their schedule, report runs under the label they ran with, and open the created chat', async () => {
  await withChromiumFixture('scheduled-prompt-runs', async ({ page, integration }, phase) => {
    const { client } = integration;
    const agent = integration.directAgents.openAi;
    const initial = await client.getScheduledPrompts();
    await client.createScheduledPrompt({
      expectedRevision: initial.revision,
      scheduledPrompt: {
        schedule: {
          type: 'recurring',
          firstRunAtUtc: nextRunAtWithBoundaryBuffer(),
          intervalMinutes: 120,
          endAtUtc: null,
        },
        target: {
          type: 'new-chat',
          executorId: client.executorId,
          agentId: agent.agentId,
          projectPath: integration.executionDirs.project,
          model: agent.provider.model,
          apiProviderId: agent.provider.providerId,
          modelEndpointId: agent.provider.endpointId,
          modelProtocol: agent.provider.protocol,
          permissionMode: 'default',
          thinkingMode: 'none',
          agentSettingsById: { [agent.agentId]: agent.agentSettings },
          tags: [],
          preambleChoice: { mode: 'defaults' },
        },
        prompt: 'Summarize new error reports.\nGroup them by service.',
      },
    });

    await page.setViewportSize({ width: 1440, height: 1000 });
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Scheduled prompts', exact: true }).click();
    const list = page.getByRole('dialog', { name: 'Scheduled Prompts', exact: true });
    const row = list.getByRole('article').filter({ hasText: 'Summarize new error reports.' });
    await browserExpect(row.locator('[data-slot="scheduled-prompt-cadence"]')).toContainText('Every 2 hours');
    await browserExpect(row).toContainText('New chat');

    phase('checking the schedule preview and its validation');
    await list.getByRole('button', { name: 'New', exact: true }).click();
    const editor = page.getByRole('dialog', { name: 'Add Scheduled Prompt', exact: true });
    await editor.getByRole('tab', { name: 'Schedule' }).click();
    await editor.getByText('Repeat', { exact: true }).click();
    const hourly = editor.getByRole('button', { name: 'Hourly', exact: true });
    await hourly.click();
    await browserExpect(hourly).toHaveAttribute('aria-pressed', 'true');
    const preview = editor.locator('[data-slot="scheduled-prompt-schedule-preview"]');
    await browserExpect(preview).toContainText('Hourly');
    await browserExpect(preview.getByRole('listitem')).toHaveCount(3);
    await editor.locator('#scheduled-prompt-date').fill('2020-01-01');
    await browserExpect(preview).toHaveText('Choose a time at least one minute from now.');
    await browserExpect(editor.getByRole('button', { name: 'Save', exact: true })).toBeDisabled();
    await editor.getByRole('button', { name: 'Back to scheduled prompts' }).click();
    await page.getByRole('button', { name: 'Discard', exact: true }).click();
    await editor.waitFor({ state: 'detached' });

    phase('waiting for the scheduled run to reach the open list');
    const lastRun = row.locator('[data-slot="scheduled-prompt-last-run"]');
    await browserExpect(lastRun).toContainText('Started a new chat', { timeout: RUN_TIMEOUT_MS });
    const run = (await client.getScheduledPrompts()).runLog.at(-1);
    expect(run).toMatchObject({ outcome: 'created-chat' });
    const createdChatId = run?.chatId;
    if (!createdChatId) throw new Error('The scheduled run did not report its chat');

    phase('editing the prompt after it ran');
    const ran = await client.getScheduledPrompts();
    const saved = ran.prompts[0];
    if (saved?.schedule.type !== 'recurring') throw new Error('The recurring prompt was not kept');
    await client.put('/api/v1/scheduled-prompts', {
      id: saved.id,
      expectedRevision: ran.revision,
      scheduledPrompt: {
        schedule: {
          type: 'recurring',
          firstRunAtUtc: saved.schedule.nextRunAt,
          intervalMinutes: saved.schedule.intervalMinutes,
          endAtUtc: saved.schedule.endAt,
        },
        target: saved.target,
        prompt: 'Triage overnight alerts.',
      },
    });
    const editedRow = list.getByRole('article').filter({ hasText: 'Triage overnight alerts.' });
    const editedLastRun = editedRow.locator('[data-slot="scheduled-prompt-last-run"]');
    await browserExpect(editedLastRun).toContainText('Started a new chat');

    phase('checking the run log keeps the label the run was recorded with');
    await list.getByRole('button', { name: 'Run Log', exact: true }).click();
    const runLog = page.getByRole('dialog', { name: 'Run Log', exact: true });
    const entry = runLog.locator('[data-slot="scheduled-run-entry"]');
    const columns = () => page.locator('[data-slot="scheduled-run-entry"]:visible').evaluate(row => {
      const head = row.closest('.library-table')!.querySelector(':scope > .row')!;
      return [head, row].map(element => Array.from(element.children, cell => Math.round(cell.getBoundingClientRect().left)));
    });
    await browserExpect(entry).toHaveCount(1);
    const [logHead, logRow] = await columns();
    await browserExpect(entry).toContainText('Started a new chat');
    await browserExpect(entry).toContainText('Summarize new error reports.');
    await browserExpect(entry).not.toContainText('Triage overnight alerts.');
    await runLog.getByRole('button', { name: 'Back to scheduled prompts', exact: true }).first().click();
    await runLog.waitFor({ state: 'detached' });

    await editedRow.getByRole('button', { name: /^Edit / }).click();
    await page.getByRole('tab', { name: 'Runs' }).click();
    const [tabHead, tabRow] = await columns();
    expect([logRow, tabRow]).toEqual([logHead, tabHead]);
    await page.getByRole('button', { name: 'Back to scheduled prompts' }).click();

    phase('opening the chat the run created');
    await editedRow.getByRole('button', { name: 'Open chat', exact: true }).click();
    await list.waitFor({ state: 'detached' });
    await browserExpect(page).toHaveURL(new RegExp(`/chat/${createdChatId}$`));
  });
}, 150_000);

test('scheduled prompt previews and save admission follow the clock while editing', async () => {
  await withChromiumFixture('scheduled-prompt-clock', async ({ page, integration }, phase) => {
    const { client } = integration;
    const agent = integration.directAgents.openAi;
    const firstRunAtUtc = '2030-01-01T09:00:00.000Z';
    const target = {
      type: 'new-chat' as const,
      executorId: client.executorId,
      agentId: agent.agentId,
      projectPath: integration.executionDirs.project,
      model: agent.provider.model,
      apiProviderId: agent.provider.providerId,
      modelEndpointId: agent.provider.endpointId,
      modelProtocol: agent.provider.protocol,
      permissionMode: 'default' as const,
      thinkingMode: 'none' as const,
      agentSettingsById: { [agent.agentId]: agent.agentSettings },
      tags: [],
      preambleChoice: { mode: 'defaults' as const },
    };
    const initial = await client.getScheduledPrompts();
    const once = await client.createScheduledPrompt({
      expectedRevision: initial.revision,
      scheduledPrompt: {
        schedule: { type: 'once', runAtUtc: firstRunAtUtc },
        target,
        prompt: 'One-off clock check',
      },
    });
    await client.createScheduledPrompt({
      expectedRevision: once.snapshot.revision,
      scheduledPrompt: {
        schedule: { type: 'recurring', firstRunAtUtc, intervalMinutes: 60, endAtUtc: null },
        target,
        prompt: 'Recurring clock check',
      },
    });

    await page.clock.install({ time: new Date('2030-01-01T08:59:30.000Z') });
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Scheduled prompts', exact: true }).click();
    const list = page.getByRole('dialog', { name: 'Scheduled Prompts', exact: true });
    await list.getByRole('article').filter({ hasText: 'One-off clock check' })
      .getByRole('button', { name: /^Edit / }).click();
    const editor = page.getByRole('dialog', { name: 'Edit Scheduled Prompt', exact: true });
    const preview = editor.locator('[data-slot="scheduled-prompt-schedule-preview"]');
    const save = editor.getByRole('button', { name: 'Save', exact: true });
    await editor.locator('#scheduled-prompt-name').fill('Clock test');
    await editor.getByRole('tab', { name: 'Schedule' }).click();
    await browserExpect(save).toBeEnabled();

    phase('letting the one-off expire without changing any inputs');
    await page.clock.fastForward(60_000);
    await browserExpect(preview).toHaveText('Choose a time at least one minute from now.');
    await browserExpect(save).toBeDisabled();
    await editor.getByRole('button', { name: 'Back to scheduled prompts' }).click();
    await page.getByRole('button', { name: 'Discard', exact: true }).click();
    await editor.waitFor({ state: 'detached' });

    phase('advancing an untouched recurring anchor in both preview and saved schedule');
    await list.getByRole('article').filter({ hasText: 'Recurring clock check' })
      .getByRole('button', { name: /^Edit / }).click();
    await editor.getByRole('tab', { name: 'Schedule' }).click();
    await editor.locator('#scheduled-prompt-name').fill('Clock test');
    await browserExpect(preview.getByRole('listitem').first()).toContainText('10:00');
    await page.clock.fastForward(60 * MINUTE_MS);
    await browserExpect(preview.getByRole('listitem').first()).toContainText('11:00');
    await browserExpect(save).toBeEnabled();
    await save.click();
    await browserExpect(save).toBeDisabled();
    await editor.getByRole('button', { name: 'Back to scheduled prompts' }).click();
    await editor.waitFor({ state: 'detached' });
    const saved = (await client.getScheduledPrompts()).prompts.find(
      (prompt) => prompt.prompt === 'Recurring clock check',
    );
    expect(saved?.schedule.nextRunAt).toBe('2030-01-01T11:00:00.000Z');
  });
}, 60_000);

test('schedule links respect unsaved edits and restore the address on cancel', async () => {
  await withChromiumFixture('scheduled-prompt-link', async ({ page, integration }) => {
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByRole('menuitem', { name: 'Scheduled prompts', exact: true }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'New', exact: true }).click();
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.press('Control+a');
    await prompt.pressSequentially('Unfinished');
    const before = page.url();
    for (const key of ['workflowSchedule', 'workflowOrigin']) {
      await page.evaluate(key => {
        const link = document.createElement('a');
        link.href = '/?' + key + '=not-listed';
        document.body.append(link);
        link.click();
        link.remove();
      }, key);
      if (key === 'workflowSchedule') {
        await page.getByRole('button', { name: 'Keep editing' }).click();
        await browserExpect(page).toHaveURL(before);
        await browserExpect(prompt).toHaveText('Unfinished');
      } else {
        await page.getByRole('button', { name: 'Discard', exact: true }).click();
        await browserExpect(page.getByRole('dialog', { name: 'Scheduled Prompts', exact: true })).toBeVisible();
        await browserExpect(page).toHaveURL(/workflowOrigin=not-listed/);
      }
    }
  });
}, 90_000);

test('a schedule link leaves a preamble draft open above Destination', async () => {
  await withChromiumFixture('schedule-preamble-link', async ({ page, integration }) => {
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByRole('menuitem', { name: 'Scheduled prompts', exact: true }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'New', exact: true }).click();
    await page.locator('#scheduled-prompt-name').fill('Keep schedule draft');
    await page.getByRole('textbox', { name: 'Prompt', exact: true }).press('Control+a');
    await page.getByRole('textbox', { name: 'Prompt', exact: true }).pressSequentially('Draft schedule prompt');
    await page.getByRole('tab', { name: 'Destination' }).click();
    await page.getByRole('button', { name: 'Edit preambles' }).click();
    await page.getByRole('button', { name: 'Manage preambles' }).click();
    await page.getByRole('dialog', { name: 'Preambles', exact: true }).getByRole('button', { name: 'New', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Markdown' }).click();
    const title = page.getByRole('textbox', { name: 'Title', exact: true });
    await title.fill('Work in progress');
    const before = page.url();
    const linked = page.waitForURL(/workflowSchedule=another/);
    await page.evaluate(() => {
      const link = document.createElement('a');
      link.href = '/?workflowSchedule=another';
      document.body.append(link);
      link.click();
      link.remove();
    });
    await linked;
    await browserExpect(page).toHaveURL(before);
    await browserExpect(title).toHaveValue('Work in progress');
    await page.getByRole('button', { name: 'Back to preambles', exact: true }).click();
    await page.getByRole('button', { name: 'Discard', exact: true }).click();
    const preambles = page.getByRole('dialog', { name: 'Preambles', exact: true });
    await browserExpect(preambles.locator('#preamble-title')).toHaveCount(0);
    await preambles.locator('[data-slot="dialog-close"]').click();
    await browserExpect(preambles).not.toBeVisible();
    const picker = page.locator('[data-slot="new-chat-preamble-selection-dialog"]');
    await browserExpect(picker).toBeVisible();
    await picker.locator('[data-slot="new-chat-preamble-cancel"]').click();
    await browserExpect(picker).not.toBeVisible();
    const schedule = page.getByRole('dialog', { name: 'Add Scheduled Prompt', exact: true });
    await browserExpect(schedule).toBeVisible();
    await browserExpect(schedule.locator('#scheduled-prompt-name')).toHaveValue('Keep schedule draft');
    await browserExpect(schedule.locator('#scheduled-prompt-text')).toHaveText('Draft schedule prompt');
    await browserExpect(schedule.getByRole('tab', { name: 'Destination', exact: true })).toHaveAttribute('aria-selected', 'true');
    await browserExpect(schedule.locator('#scheduled-project-path')).toBeVisible();
  });
}, 90_000);

test('a nonexistent spring start marks the start even with an end date', async () => {
  await withChromiumFixture('schedule-dst-gap', async ({ page, integration }) => {
    const cdp = await page.context().newCDPSession(page);
    await cdp.send('Emulation.setTimezoneOverride', { timezoneId: 'America/New_York' });
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByRole('menuitem', { name: 'Scheduled prompts', exact: true }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'New', exact: true }).click();
    await page.getByRole('tab', { name: 'Schedule' }).click();
    await page.getByText('Repeat', { exact: true }).click();
    await page.getByText('On a date', { exact: true }).click();
    await page.locator('#scheduled-prompt-date').fill('2030-03-10');
    await page.locator('#scheduled-prompt-time').fill('02:30');
    await page.locator('#scheduled-prompt-end').fill('2030-03-12');
    await browserExpect(page.locator('#scheduled-prompt-end')).not.toHaveAttribute('aria-invalid', 'true');
    await browserExpect(page.locator('#scheduled-prompt-time')).toHaveAttribute('aria-invalid', 'true');
  });
}, 90_000);
