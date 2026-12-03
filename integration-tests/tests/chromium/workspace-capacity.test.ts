import { expect, test } from 'bun:test';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { canonicalWorkspaceSnapshot } from '../../../web/src/lib/workspace/canonical-layout.js';
import { reduceWorkspaceLayout } from '../../../web/src/lib/workspace/workspace-layout.svelte.js';
import { serializeWorkspaceLayout } from '../../../web/src/lib/workspace/layout-schema.js';
import { collectWindowNodes } from '../../../web/src/lib/workspace/window-tree.js';
import {
  portableSingletonDescriptor,
  type WorkspaceWindowId,
} from '../../../web/src/lib/workspace/surface-types.js';
import { parseTerminalStreamServerMessage } from '../../../contract/terminal.js';
import { withTimeout } from '../../support/deferred.js';

declare global {
  interface Window {
    capacityInputToPaintMs: number | null;
  }
}

async function initializeCapacityProject(project: string): Promise<void> {
  await writeFile(
    join(project, 'capacity.txt'),
    'Synthetic capacity editor fixture.\n'.repeat(1000),
  );
  for (const args of [
    ['init'],
    ['config', 'user.name', 'Fixture'],
    ['config', 'user.email', 'fixture@example.test'],
    ['add', '.'],
    ['commit', '-m', 'Synthetic baseline'],
  ]) {
    const command = Bun.spawn(['git', ...args], {
      cwd: project,
      stdout: 'ignore',
      stderr: 'pipe',
    });
    const [exitCode, stderr] = await Promise.all([
      command.exited,
      new Response(command.stderr).text(),
    ]);
    if (exitCode !== 0) throw new Error(stderr);
  }
}

test('opens generic commands as tabs when narrow geometry blocks new windows', async () => {
  await withChromiumFixture(
    'workspace-narrow-generic-placement',
    async (fixture) => {
      const { page, integration } = fixture;
      await initializeCapacityProject(integration.dirs.project);
      const chatId = integration.newChatId();
      const started = await integration.client.startDirectChat({
        chatId,
        content: 'Synthetic narrow placement fixture',
        projectPath: integration.dirs.project,
        agent: integration.directAgents.openAi,
      });
      await integration.client.waitForTurnTerminal(chatId, started.turnId);
      await page.setViewportSize({ width: 800, height: 400 });
      await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`, {
        waitUntil: 'domcontentloaded',
      });
      await page.waitForFunction(
        () => document.querySelectorAll('[data-workspace-window-id]').length === 1,
      );
      const currentWindow = page.locator('[data-workspace-window-current="true"]');
      const windowId = await currentWindow.getAttribute('data-workspace-window-id');

      for (const [command, surfacePrefix] of [
        ['Switch to Git', 'singleton:git'],
        ['New terminal', 'terminal:'],
      ] as const) {
        await page.keyboard.press('Control+p');
        await page.getByRole('combobox').fill(command);
        await page.getByRole('option', { name: command }).click();
        await page.waitForFunction(
          ({ id, prefix }) =>
            document
              .querySelector(`[data-workspace-window-id="${id}"]`)
              ?.getAttribute('data-workspace-window-active-surface')
              ?.startsWith(prefix),
          { id: windowId, prefix: surfacePrefix },
        );
        expect(await page.locator('[data-workspace-window-id]').count()).toBe(1);
        expect(await currentWindow.getAttribute('data-workspace-window-id')).toBe(
          windowId,
        );
        expect(
          await page
            .getByText('Not enough space to split this window.', { exact: true })
            .count(),
        ).toBe(0);
      }
      await page.locator('.xterm-helper-textarea').waitFor({ state: 'attached' });
      fixture.assertNoBrowserErrors();
    },
    undefined,
    { serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' } },
  );
}, 60_000);

function capacityLayout(count: number, rows: number, chatIds: string[]) {
  let snapshot = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
    { type: 'close-window', windowId: 'window-files' },
    { type: 'set-window-chat', windowId: 'window-main', chatId: chatIds[0]! },
  ]);
  const columns = count / rows;
  const columnIds: WorkspaceWindowId[] = ['window-main'];
  for (let index = 1; index < columns; index++) {
    const windowId: WorkspaceWindowId = `window-column-${index}`;
    snapshot = reduceWorkspaceLayout(snapshot, [
      {
        type: 'open-chat-in-new-window',
        chatId: `capacity-placeholder-${windowId}`,
        targetWindowId: columnIds[index - 1]!,
        edge: 'right',
        newWindowId: windowId,
        partitionId: `partition-column-${index}`,
      },
      {
        type: 'set-partition-ratio',
        partitionId: `partition-column-${index}`,
        ratio: 1 / (columns - index + 1),
      },
    ]);
    columnIds.push(windowId);
  }
  for (const [column, windowId] of columnIds.entries()) {
    let targetWindowId = windowId;
    for (let row = 1; row < rows; row++) {
      const newWindowId: WorkspaceWindowId = `window-row-${column}-${row}`;
      const partitionId = `partition-row-${column}-${row}` as const;
      snapshot = reduceWorkspaceLayout(snapshot, [
        {
          type: 'open-chat-in-new-window',
          chatId: `capacity-placeholder-${newWindowId}`,
          targetWindowId,
          edge: 'bottom',
          newWindowId,
          partitionId,
        },
        { type: 'set-partition-ratio', partitionId, ratio: 1 / (rows - row + 1) },
      ]);
      targetWindowId = newWindowId;
    }
  }
  const windows = collectWindowNodes(snapshot.desktopRoot);
  for (const [index, window] of windows.entries()) {
    if (index < count - 3) {
      snapshot = reduceWorkspaceLayout(snapshot, [
        {
          type: 'set-window-chat',
          windowId: window.id,
          chatId: chatIds[index]!,
        },
      ]);
    } else if (index < count - 1) {
      const surface = portableSingletonDescriptor(index === count - 3 ? 'files' : 'git');
      snapshot = reduceWorkspaceLayout(snapshot, [
        { type: 'register-surface', surface, windowId: window.id },
        { type: 'remove-surface', surfaceId: window.tabs.activeId },
        {
          type: 'activate-window-tab',
          windowId: window.id,
          surfaceId: surface.id,
        },
      ]);
    }
  }
  // The final window exercises real split admission rather than restored topology.
  snapshot = reduceWorkspaceLayout(snapshot, [
    { type: 'close-window', windowId: windows.at(-1)!.id },
  ]);
  return {
    persisted: serializeWorkspaceLayout(snapshot),
    anchor: windows.at(-2)!.id,
  };
}

for (const [count, rows] of [[4, 2], [6, 2], [8, 2], [12, 2], [16, 2], [25, 5]] as const) {
  test(`retains and exercises ${count} populated workspace windows`, async () => {
    await withChromiumFixture(
      `workspace-capacity-${count}`,
      async (fixture, markPhase) => {
        const { page, integration } = fixture;
        await page.addInitScript(() => {
          window.capacityInputToPaintMs = null;
          document.addEventListener(
            'pointerdown',
            () => {
              const started = performance.now();
              requestAnimationFrame(() =>
                requestAnimationFrame(() => {
                  window.capacityInputToPaintMs = performance.now() - started;
                }),
              );
            },
            { capture: true },
          );
        });
        const project = integration.dirs.project;
        await initializeCapacityProject(project);
        let output = '';
        let terminalReady!: () => void;
        const terminalEcho = new Promise<void>((resolve) => {
          terminalReady = resolve;
        });
        page.on('websocket', (socket) =>
          socket.on('framereceived', ({ payload }) => {
            const message = parseTerminalStreamServerMessage(
              JSON.parse(payload.toString()),
            );
            if (message?.type !== 'terminal-output') return;
            output = (output + message.data).slice(-8192);
            if (output.includes('capacity-terminal-ready\r\n')) terminalReady();
          }),
        );
        const viewport = { width: count <= 12 ? 2560 : 3840, height: rows === 5 ? 2160 : 1440 };
        await page.setViewportSize(viewport);
        markPhase('populating independent conversations');
        const turnsPerChat = 24;
        const chatIds: string[] = [];
        for (let chatIndex = 0; chatIndex < count - 3; chatIndex++) {
          const chatId = integration.newChatId();
          chatIds.push(chatId);
          for (let turn = 0; turn < turnsPerChat; turn++) {
            const content =
              `capacity-${chatIndex}-${turn}\n` +
              Array.from(
                { length: 12 },
                (_, line) =>
                  `Synthetic example ${line}: a deterministic paragraph for transcript rendering.`,
              ).join('\n');
            const accepted =
              turn === 0
                ? await integration.client.startDirectChat({
                    chatId,
                    content,
                    projectPath: integration.dirs.project,
                    agent: integration.directAgents.openAi,
                  })
                : await integration.client.runDirectChat({
                    chatId,
                    content,
                    agent: integration.directAgents.openAi,
                  });
            await integration.client.waitForTurnTerminal(chatId, accepted.turnId);
          }
        }
        const { persisted, anchor } = capacityLayout(count, rows, chatIds);
        await page.addInitScript((layout) => {
          if (!localStorage.getItem('capacity-seeded')) {
            localStorage.setItem('workspace_layout_v2', JSON.stringify(layout));
            localStorage.setItem('capacity-seeded', 'true');
          }
        }, persisted);
        await page.goto(`${integration.garcon.baseUrl}/chat/${chatIds[0]}`, {
          waitUntil: 'domcontentloaded',
        });
        await page.locator('[data-chat-scroll-viewport]').first().waitFor();
        await page.waitForFunction(
          (expected) =>
            document.querySelectorAll('[data-workspace-window-id]').length === expected,
          count - 1,
        );
        markPhase('resizing and restoring the populated layout on the same host');
        const rowDivider = page.locator('[role="separator"][aria-orientation="horizontal"]').first();
        const initialRatio = await rowDivider.getAttribute('aria-valuenow');
        await rowDivider.press('ArrowDown');
        const resizedRatio = await rowDivider.getAttribute('aria-valuenow');
        expect(resizedRatio).not.toBe(initialRatio);
        const placements = await page
          .locator('[data-workspace-window-id]')
          .evaluateAll((windows) =>
            windows.map((element) => ({
              id: element.getAttribute('data-workspace-window-id'),
              activeSurface: element.getAttribute('data-workspace-window-active-surface'),
            })),
          );
        await page.reload({ waitUntil: 'domcontentloaded' });
        await page.waitForFunction((expected) => {
          const windows = document.querySelectorAll('[data-workspace-window-id]');
          return (
            windows.length === expected.length &&
            expected.every(({ id, activeSurface }, index) => {
              const element = windows[index]!;
              return (
                element.getAttribute('data-workspace-window-id') === id &&
                element.getAttribute('data-workspace-window-active-surface') === activeSurface
              );
            })
          );
        }, placements);
        await page.waitForFunction(
          (ratio) => document.querySelector('[role="separator"][aria-orientation="horizontal"]')
            ?.getAttribute('aria-valuenow') === ratio,
          resizedRatio,
        );
        await page.waitForFunction(
          (expected) => document.querySelectorAll('[data-chat-scroll-viewport]').length === expected,
          chatIds.length,
        );
        for (const [index, chatId] of chatIds.entries()) {
          await page.locator(`[data-conversation-panel-chat-id="${chatId}"]`)
            .getByText(`echo:capacity-${index}-${turnsPerChat - 1}`, { exact: false }).waitFor();
        }
        await page
          .locator(`[data-workspace-window-titlebar="${anchor}"]`)
          .click({ position: { x: 20, y: 3 } });
        markPhase('creating the final window through automatic directional placement');
        await page.keyboard.press('Control+p');
        await page.getByRole('combobox').fill('New terminal');
        await page.getByRole('option', { name: /New terminal/i }).click();
        await page.waitForFunction(
          (expected) =>
            document.querySelectorAll('[data-workspace-window-id]').length === expected,
          count,
        );
        await page.locator('.xterm-helper-textarea').waitFor({ state: 'attached' });
        const terminalInput = page.locator('.xterm-helper-textarea');
        await terminalInput.focus();
        await page.keyboard.type('printf "capacity-terminal-ready\\n"');
        await page.keyboard.press('Enter');
        await withTimeout(terminalEcho, 10_000, () => 'Terminal did not echo input.');

        const hostSize = await page
          .locator('.workspace-host-region')
          .evaluate((element) => {
            const { width, height } = element.getBoundingClientRect();
            return { width, height };
          });
        expect(hostSize).toEqual({ width: viewport.width - 320, height: viewport.height });
        const dimensions = await page
          .locator('[data-workspace-window-id]')
          .evaluateAll((windows) =>
            windows.map((element) => {
              const { width, height } = element.getBoundingClientRect();
              return { width, height };
            }),
          );
        expect(
          dimensions.every(({ width, height }) => width >= 360 && height >= 240),
        ).toBe(true);
        const cdp = await page.context().newCDPSession(page);
        await cdp.send('Performance.enable');
        await cdp.send('HeapProfiler.collectGarbage');
        const beforeMetrics = await cdp.send('Performance.getMetrics');

        await page
          .locator(
            `[data-file-tree-row] [role="rowheader"][title="${join(project, 'capacity.txt')}"]`,
          )
          .locator('..')
          .click();
        const editor = page.locator('.cm-content[contenteditable="true"]');
        await editor.waitFor();
        await editor.fill('Unsaved synthetic capacity edit');

        markPhase('cycling populated tiled windows while a conversation is processing');
        const held = integration.fakeProviders.openAi.holdNext({
          lastUserText: 'capacity-processing',
        });
        const turn = await integration.client.runDirectChat({
          chatId: chatIds[0]!,
          content: 'capacity-processing',
          agent: integration.directAgents.openAi,
        });
        await held.received;
        const windowIds = await page
          .locator('[data-workspace-window-id]')
          .evaluateAll((windows) =>
            windows.map((window) => window.getAttribute('data-workspace-window-id')!),
          );
        const samples: number[] = [];
        const paintSamples: number[] = [];
        try {
          for (let iteration = 0; iteration < 100; iteration++) {
            const windowId = windowIds[iteration % count]!;
            await page.evaluate(() => {
              window.capacityInputToPaintMs = null;
            });
            const started = performance.now();
            await page
              .locator(`[data-workspace-window-titlebar="${windowId}"]`)
              .click({ position: { x: 20, y: 3 } });
            await page.waitForFunction(
              (id) =>
                document
                  .querySelector(`[data-workspace-window-id="${id}"]`)
                  ?.getAttribute('data-workspace-window-current') === 'true',
              windowId,
            );
            samples.push(performance.now() - started);
            await page.waitForFunction(() => window.capacityInputToPaintMs !== null);
            paintSamples.push(await page.evaluate(() => window.capacityInputToPaintMs!));
          }
        } finally {
          held.releaseEcho();
          await integration.client.waitForTurnTerminal(chatIds[0]!, turn.turnId);
        }

        markPhase('merging windows while preserving drafts and the dirty editor');
        if (chatIds[1]) {
          await page
            .locator('[data-workspace-window-titlebar="' + windowIds[1] + '"]')
            .click({ position: { x: 20, y: 3 } });
          await page
            .locator('textarea[placeholder="Reply..."]')
            .fill('Background chat draft retained');
        }
        await page
          .locator('[data-workspace-window-titlebar="window-main"]')
          .click({ position: { x: 20, y: 3 } });
        await page
          .locator('textarea[placeholder="Reply..."]')
          .fill('capacity draft retained');
        await page.setViewportSize({ width: 780, height: 300 });
        await page.waitForFunction(
          () => document.querySelectorAll('[data-workspace-window-id]').length === 1,
        );
        expect(
          await page
            .locator('[data-workspace-window-current="true"]')
            .getAttribute('data-workspace-window-id'),
        ).toBe('window-main');
        expect(await page.locator('textarea[placeholder="Reply..."]').inputValue()).toBe(
          'capacity draft retained',
        );
        await page.setViewportSize(viewport);
        await page.waitForFunction(() => {
          const raw = localStorage.getItem('workspace_layout_v2');
          return raw !== null && JSON.parse(raw).root.type === 'window';
        });
        if (chatIds[1]) {
          await page.locator('[data-sidebar-virtual-row="' + chatIds[1] + '"]').click();
          await page.waitForFunction(
            () =>
              document.querySelector<HTMLTextAreaElement>(
                'textarea[placeholder="Reply..."]',
              )?.value === 'Background chat draft retained',
          );
          await page.locator('[data-sidebar-virtual-row="' + chatIds[0] + '"]').click();
          await page.waitForFunction(
            () =>
              document.querySelector<HTMLTextAreaElement>(
                'textarea[placeholder="Reply..."]',
              )?.value === 'capacity draft retained',
          );
        }
        await page.locator('[role="tab"][aria-controls*="-panel-terminal:"]').click();
        await terminalInput.waitFor({ state: 'attached' });
        await terminalInput.focus();
        output = '';
        const mergedEcho = new Promise<void>((resolve) => {
          terminalReady = resolve;
        });
        await page.keyboard.type('printf "capacity-terminal-ready\\n"');
        await page.keyboard.press('Enter');
        await withTimeout(mergedEcho, 10000, () => 'Merged terminal did not echo input');
        const editorTab = page.getByRole('tab', { name: 'capacity.txt *', exact: true });
        await editorTab.click();
        await editor.waitFor();
        expect(await editor.textContent()).toContain('Unsaved synthetic capacity edit');
        await editor.focus();
        await page.keyboard.press('Control+s');
        await page.locator('[aria-label="Unsaved"]').waitFor({ state: 'hidden' });
        await cdp.send('HeapProfiler.collectGarbage');
        const stressMetrics = await cdp.send('Performance.getMetrics');
        await page.reload({ waitUntil: 'domcontentloaded' });
        await page.waitForFunction(
          (expected) =>
            document.querySelectorAll(
              '[data-workspace-window-id]:not([aria-hidden="true"])',
            ).length === expected,
          1,
        );
        expect(
          await page
            .locator('[data-workspace-window-id]')
            .evaluateAll((windows) =>
              windows.map((window) => window.getAttribute('data-workspace-window-id')),
            ),
        ).toEqual(['window-main']);
        await cdp.send('HeapProfiler.collectGarbage');
        const afterMetrics = await cdp.send('Performance.getMetrics');
        for (const sample of [beforeMetrics, stressMetrics, afterMetrics]) {
          const measured = Object.fromEntries(sample.metrics.map(({ name, value }) => [name, value]));
          expect(measured.JSHeapUsedSize).toBeLessThan(768 * 1024 * 1024);
          expect(measured.Nodes).toBeLessThan(100_000);
        }
        const values = Object.fromEntries(afterMetrics.metrics.map(({ name, value }) => [name, value]));
        samples.sort((a, b) => a - b);
        paintSamples.sort((a, b) => a - b);
        const report = {
          count,
          browser: fixture.browser.version(),
          hostSize,
          dimensions,
          p50ClickToCurrentMs: samples[49],
          p95ClickToCurrentMs: samples[94],
          p95InputToPaintMs: paintSamples[94],
          paintSamples,
          samples,
          beforeMetrics: beforeMetrics.metrics,
          stressMetrics: stressMetrics.metrics,
          afterMetrics: afterMetrics.metrics,
        };
        await mkdir(join(import.meta.dir, '../../artifacts/chromium'), {
          recursive: true,
        });
        await writeFile(
          join(
            import.meta.dir,
            `../../artifacts/chromium/workspace-capacity-${count}.json`,
          ),
          JSON.stringify(report, null, 2),
        );
        console.log(
          `Workspace capacity ${count}: heap=${Math.round(values.JSHeapUsedSize! / 1048576)}MiB nodes=${values.Nodes} p95-input-to-paint=${Math.round(paintSamples[94]!)}ms automation-p95=${Math.round(samples[94]!)}ms`,
        );
        fixture.assertNoBrowserErrors();
      },
      undefined,
      { serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' } },
    );
  }, 180_000);
}
