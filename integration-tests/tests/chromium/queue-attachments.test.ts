import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import type { Locator, Page } from 'playwright';
import {
  authenticateChromiumContext,
  withChromiumFixture,
  type ChromiumFixture,
} from '../../support/chromium-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';

const IMAGE = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
  'base64',
);

const EXECUTION_REQUEST_PATHS = new Set([
  '/api/v1/chats/start',
  '/api/v1/chats/run',
  '/api/v1/chats/interrupt-and-send',
  '/api/v1/chats/queue/entries',
  '/api/v1/chats/queue/entries/steer',
  '/api/v1/chats/steer',
  '/api/v1/chats/compact',
  '/api/v1/chats/fork',
  '/api/v1/chats/fork-run',
]);

const ATTACHED_IMAGE_COMMANDS = [
  {
    text: '/compact ',
    notice: 'Compact commands are text-only. Remove the attachments and try again.',
  },
  {
    text: '/fork ',
    notice: 'Fork without a message cannot include attachments. Remove the attachments and try again.',
  },
] as const;

function executionRequestLog(page: Page): () => readonly string[] {
  const requests: string[] = [];
  page.on('request', (request) => {
    const path = new URL(request.url()).pathname;
    if (EXECUTION_REQUEST_PATHS.has(path)) requests.push(`${request.method()} ${path}`);
  });
  return () => [...requests];
}

function attachmentChip(page: Page): Locator {
  return page.getByRole('button', { name: 'Remove attachment queued.png', exact: true });
}

async function attachImage(page: Page): Promise<Locator> {
  await page.locator('[data-composer] input[type="file"]').setInputFiles({
    name: 'queued.png',
    mimeType: 'image/png',
    buffer: IMAGE,
  });
  const attachment = attachmentChip(page);
  await browserExpect(attachment).toBeVisible();
  return attachment;
}

async function expectRefusedWithImage(
  page: Page,
  command: (typeof ATTACHED_IMAGE_COMMANDS)[number],
  submit: () => Promise<void>,
): Promise<void> {
  const composer = page.locator('[data-composer] textarea');
  const notices = page.locator('[data-chat-scroll-viewport]').getByText(command.notice, { exact: true });
  await composer.fill(command.text);
  const noticesBefore = await notices.count();
  await submit();
  await browserExpect(notices).toHaveCount(noticesBefore + 1);
  await browserExpect(notices.last()).toBeVisible();
  await browserExpect(composer).toHaveValue(command.text);
  await browserExpect(attachmentChip(page)).toBeVisible();
}

async function expectRefusedFromPhoneSendButton(
  fixture: ChromiumFixture,
  chatId: string,
): Promise<void> {
  const { browser, integration, watchBrowserErrors, assertNoBrowserErrors } = fixture;
  const context = await browser.newContext({
    viewport: { width: 390, height: 844 },
    isMobile: true,
    hasTouch: true,
    serviceWorkers: 'block',
  });
  watchBrowserErrors(context);
  try {
    await authenticateChromiumContext(context, integration);
    await context.addInitScript(seedLocalSettings, { allowDirectChats: true, composerInputMode: 'source' });
    const phone = await context.newPage();
    const phoneRequests = executionRequestLog(phone);
    phone.setDefaultTimeout(20_000);
    phone.setDefaultNavigationTimeout(20_000);
    await phone.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const composerRegion = phone.locator('[data-composer]');
    const queueButton = composerRegion.getByRole('button', { name: 'Queue message', exact: true });
    await browserExpect(queueButton).toBeVisible({ timeout: 20_000 });
    await attachImage(phone);
    const sendButton = composerRegion.getByRole('button', { name: 'Send message', exact: true });
    for (const command of ATTACHED_IMAGE_COMMANDS) {
      await expectRefusedWithImage(phone, command, () => sendButton.tap());
    }
    expect(phoneRequests()).toEqual([]);
  } finally {
    await context.close();
  }
  assertNoBrowserErrors();
}

test('queues a composer image behind a running turn, sends it with its own turn, and refuses /compact and a bare /fork that keep it', async () => {
  await withChromiumFixture('queue-attachments', async (fixture, phase) => {
    const { page, integration, assertNoBrowserErrors } = fixture;
    const { client, directAgents, fakeProviders } = integration;
    const chatId = integration.newChatId();
    const held = fakeProviders.anthropic.holdNext({ lastUserText: 'Synthetic running turn' });
    await client.startDirectChat({
      chatId,
      content: 'Synthetic running turn',
      projectPath: integration.dirs.project,
      agent: directAgents.anthropic,
    });
    await held.received;
    const executionRequests = executionRequestLog(page);

    phase('attaching an image while the composer queues');
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const composer = page.getByPlaceholder('Reply...', { exact: true });
    const queueButton = page.getByRole('button', { name: 'Queue message', exact: true });
    await browserExpect(queueButton).toBeVisible({ timeout: 20_000 });
    await composer.fill('Synthetic queued caption');
    const draftAttachment = await attachImage(page);
    await browserExpect(queueButton).toBeEnabled();

    phase('refusing /compact and a bare /fork that keep the image from the keyboard while the turn runs');
    for (const command of ATTACHED_IMAGE_COMMANDS) {
      await expectRefusedWithImage(page, command, () => composer.press('Enter'));
      await expectRefusedWithImage(page, command, () => composer.press('Control+Enter'));
    }
    expect(executionRequests()).toEqual([]);

    phase('refusing /compact and a bare /fork that keep the image from the Send button on a phone while the turn runs');
    await expectRefusedFromPhoneSendButton(fixture, chatId);
    await page.bringToFront();

    phase('queueing the image from the keyboard');
    await composer.fill('Synthetic queued caption');
    await browserExpect(queueButton).toBeEnabled();
    const queueRequest = page.waitForRequest((request) => (
      new URL(request.url()).pathname === '/api/v1/chats/queue/entries'
      && request.method() === 'POST'
    ));
    await composer.press('Enter');
    expect((await queueRequest).postDataJSON()).toMatchObject({
      chatId,
      content: 'Synthetic queued caption',
      images: [{
        name: 'queued.png',
        mimeType: 'image/png',
        data: `data:image/png;base64,${IMAGE.toString('base64')}`,
      }],
    });
    const dock = page.locator('[data-queue-status-summary]');
    await browserExpect(dock.locator('[data-queue-preview]')).toHaveText('Synthetic queued caption');
    await browserExpect(dock.locator('[data-queue-preview-attachments]'))
      .toHaveAttribute('title', 'queued.png');
    await browserExpect(draftAttachment).toHaveCount(0);
    await browserExpect(composer).toHaveValue('');

    phase('dispatching the queued image after the running turn');
    held.releaseEcho();
    const received = await fakeProviders.anthropic.waitForRequest({
      lastUserText: 'Synthetic queued caption',
    });
    expect(received.body.messages.findLast((entry) => entry.role === 'user')?.content)
      .toEqual(expect.arrayContaining([{
        type: 'image',
        source: { type: 'base64', media_type: 'image/png', data: IMAGE.toString('base64') },
      }]));
    await browserExpect(dock).toHaveCount(0);
    await browserExpect(page.getByRole('img', { name: 'queued.png', exact: true })).toBeVisible();

    phase('refusing /compact and a bare /fork that keep the image once the chat is idle');
    const sendButton = page.locator('[data-composer]').getByRole('button', { name: 'Send message', exact: true });
    await browserExpect(sendButton).toHaveCount(1, { timeout: 20_000 });
    await attachImage(page);
    for (const command of ATTACHED_IMAGE_COMMANDS) {
      await expectRefusedWithImage(page, command, () => composer.press('Enter'));
    }
    expect(executionRequests()).toEqual(['POST /api/v1/chats/queue/entries']);
    assertNoBrowserErrors();
  });
}, 120_000);
