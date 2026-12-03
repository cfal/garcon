import { describe, expect, test } from 'bun:test';
import type {
  ChatCanvas,
  CanvasContent,
  CanvasListResponse,
} from '../../../contract/chat-canvas.js';
import { withE2eFixture } from '../../support/e2e-fixture.js';
import { SpaDriver } from '../../support/spa-driver.js';

const endpoint = '/api/v1/chat-canvases';

describe('Lightpanda Chat Canvas', () => {
  test('creates a board, groups live chats, and retains edits after reload', async () => {
    await withE2eFixture('chat-canvas-editing', async (fixture) => {
      const app = new SpaDriver(fixture.page, fixture.integration);
      await app.setViewport(1440, 900);
      await app.open();
      await fixture.waitForSpaWebSocket();
      await app.startOpenAiDirectChat('canvas-synthetic-chat');
      await app.waitForText('echo:canvas-synthetic-chat');
      const chat = (await fixture.integration.client.listChats()).sessions.find(
        (entry) => entry.preview.firstMessage === 'canvas-synthetic-chat',
      );
      if (!chat) throw new Error('Synthetic chat was not listed');
      await app.selectWorkspaceWindowSurface('Open Canvas');
      await fixture.page.waitForSelector('[data-canvas-panel]');
      await app.waitForText('Create canvas');
      await app.clickButton('Create canvas');
      await app.fill('[role="dialog"] input', 'Project diagram');
      await app.clickButton('Apply');
      await fixture.page.waitForFunction(
        () => !document.querySelector('[role="dialog"]'),
      );
      await fixture.page.waitForSelector('[data-canvas-flow]');
      await app.clickButton('List');
      for (const title of ['Research', 'Implementation']) {
        await app.clickButton('Add box');
        await app.fill('[role="dialog"] input', title);
        await app.clickButton('Apply');
        await fixture.page.waitForFunction(
          () => !document.querySelector('[role="dialog"]'),
        );
        await fixture.page.waitForFunction(
          ({ selector, text }) =>
            document.querySelector(selector)?.textContent?.includes(text),
          {},
          { selector: '[data-canvas-list]', text: title },
        );
      }
      await app.clickButton('Add chats');
      await fixture.page.waitForSelector(
        '[role="dialog"] input[type="checkbox"]',
      );
      await fixture.page.evaluate(() => {
        const dialog = document.querySelector('[role="dialog"]')!;
        dialog
          .querySelector<HTMLInputElement>('input[type="checkbox"]')!
          .click();
      });
      await app.clickButton('Add selected chats');
      await fixture.page.waitForSelector('[data-canvas-list] li button');
      await app.clickButton('Undo');
      await fixture.page.waitForFunction(
        () =>
          !document.querySelector('[data-canvas-list] [data-canvas-chat-card]'),
      );
      await app.clickButton('Redo');
      await fixture.page.waitForFunction(
        ({ selector, text }) =>
          document.querySelector(selector)?.textContent?.includes(text),
        {},
        { selector: '[data-canvas-panel] [role="status"]', text: 'Saved' },
      );
      const catalog =
        await fixture.integration.client.get<CanvasListResponse>(endpoint);
      expect(catalog.canvases).toHaveLength(1);
      const board = await fixture.integration.client.get<ChatCanvas>(
        `${endpoint}?id=${catalog.canvases[0].id}`,
      );
      expect(board.content.title).toBe('Project diagram');
      const box = board.content.nodes.find(
        (node) => node.type === 'box' && node.title === 'Implementation',
      )!;
      expect(
        board.content.nodes.find((node) => node.type === 'chat'),
      ).toMatchObject({ chatId: chat.id, boxId: box.id });

      await fixture.page.reload({ waitUntil: [] });
      await fixture.page.waitForSelector(
        '[data-workspace-window-current="true"]',
      );
      await app.selectWorkspaceWindowSurface('Canvas');
      await fixture.page.waitForSelector('[data-canvas-flow]');
      await app.clickButton('List');
      await fixture.page.waitForFunction(
        ({ selector, text }) =>
          document.querySelector(selector)?.textContent?.includes(text),
        {},
        { selector: '[data-canvas-list]', text: 'canvas-synthetic-chat' },
      );
      await app.clickButton('Open chat', { last: true });
      await app.waitForSelectedChat(chat.id);
      fixture.assertNoBrowserErrors();
    });
  });
});

test('keeps unapplied connection labels scoped to the selected connection', async () => {
  await withE2eFixture('canvas-inspector-label-selection', async (fixture) => {
    const content: CanvasContent = {
      title: 'Connection labels',
      nodes: [
        { id: 'a', type: 'box', title: 'Research', position: { x: 0, y: 0 } },
        { id: 'b', type: 'box', title: 'Implementation', position: { x: 400, y: 0 } },
        { id: 'c', type: 'box', title: 'Validation', position: { x: 800, y: 0 } },
      ],
      connections: [
        { id: 'first', source: 'a', target: 'b', sourceSide: 'right', targetSide: 'left', label: '' },
        { id: 'second', source: 'b', target: 'c', sourceSide: 'right', targetSide: 'left', label: '' },
      ],
    };
    await fixture.integration.client.post(endpoint, { id: 'labels', content });
    const app = new SpaDriver(fixture.page, fixture.integration);
    await app.setViewport(1440, 900);
    await app.open();
    await fixture.waitForSpaWebSocket();
    await app.selectWorkspaceWindowSurface('Open Canvas');
    await fixture.page.waitForSelector('[data-canvas-flow]');
    await app.clickButton('List');
    await app.clickButton('Research → Implementation');
    const labelInput = '[aria-label="Connection label"]';
    await fixture.page.waitForSelector(labelInput);
    await app.fill(labelInput, 'Unapplied first label');
    await app.clickButton('Implementation → Validation');
    expect(await fixture.page.$eval(labelInput, (input) => (input as HTMLInputElement).value)).toBe('');
    await app.fill(labelInput, 'Applied second label');
    await app.clickButton('Apply');
    await fixture.page.waitForFunction(() => document.querySelector('[data-canvas-panel] [role="status"]')?.textContent === 'Saved');
    const saved = await fixture.integration.client.get<ChatCanvas>(`${endpoint}?id=labels`);
    expect(saved.content.connections.map((edge) => [edge.id, edge.label])).toEqual([
      ['first', ''], ['second', 'Applied second label'],
    ]);
    fixture.assertNoBrowserErrors();
  });
}, 60_000);
