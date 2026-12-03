import { expect, test } from 'bun:test';
import { existsSync, watch } from 'node:fs';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';

// Stops a deadlocked test before model discovery's own deadline can end the hold.
const PROBE_WATCHDOG_MS = 8_000;

interface SettingsProbe {
  hold(chatId: string, cursor: number): Promise<void>;
  release(): Promise<void>;
  assertHeld(): void;
  stop(): Promise<void>;
}

async function withSettingsProbe(
  name: string,
  run: (fixture: IntegrationFixture, probe: SettingsProbe) => Promise<void>,
): Promise<void> {
  const serverEnvironment: Record<string, string> = {};
  await withIntegrationFixture(name, async (fixture) => {
    const root = fixture.dirs.root;
    const enteredPath = join(root, 'probe-entered');
    const returnedPath = join(root, 'probe-returned');
    const release = () => writeFile(join(root, 'probe-release'), '');
    const assertHeld = () => {
      if (existsSync(returnedPath)) throw new Error('Settings discovery returned before the fixture released it');
    };
    let stopping: Promise<void> | undefined;
    try {
      await run(fixture, {
        async hold(chatId, cursor) {
          await fixture.client.waitForStartupPreferences();
          await fixture.client.waitForEvent(
            (event) => event.type === 'settings-changed',
            'initial chat settings published',
            { afterIndex: cursor },
          );
          const entered = new Deferred<void>();
          const watcher = watch(root, () => {
            if (existsSync(enteredPath)) entered.resolve();
          });
          try {
            await writeFile(join(root, 'probe-armed'), '');
            await fixture.client.put('/api/v1/chats/pin', { chatId, isPinned: true });
            await withTimeout(entered.promise, PROBE_WATCHDOG_MS, () => 'The settings snapshot never started Local model discovery');
            assertHeld();
          } finally {
            watcher.close();
          }
        },
        release() {
          assertHeld();
          return release();
        },
        assertHeld,
        stop: () => stopping ??= fixture.garcon.stop(),
      });
    } finally {
      await release();
      await stopping?.catch(() => undefined);
    }
  }, {
    executionBackend: 'remote-executor-dials',
    serverEnvironment,
    executorEnvironment: { GARCON_ANTIGRAVITY_BINARY: '/does-not-exist/agy' },
    async prepareControllerWorkspace(dirs) {
      const binary = join(dirs.root, 'probe-agy');
      serverEnvironment.GARCON_ANTIGRAVITY_BINARY = binary;
      // The pin must trigger real Local discovery without using a live provider.
      await writeFile(binary, `#!${process.execPath}
import { existsSync, watch, writeFileSync } from 'node:fs';
const marker = name => new URL('probe-' + name, import.meta.url);
if (process.argv[2] === 'models' && existsSync(marker('armed'))) {
  try {
    await new Promise(resolve => {
      const released = () => {
        if (!existsSync(marker('release'))) return;
        watcher.close();
        resolve();
      };
      const watcher = watch(new URL('.', import.meta.url), released);
      writeFileSync(marker('entered'), '');
      released();
    });
  } finally {
    writeFileSync(marker('returned'), '');
  }
}
console.error('Synthetic model listing unavailable');
process.exit(1);
`, { mode: 0o700 });
    },
  });
}

test.skipIf(process.platform === 'win32')('shutdown aborts an active turn before waiting on a dependent settings snapshot', async () => {
  await withSettingsProbe('shutdown-abort-before-settings', async (fixture, probe) => {
    const content = 'Synthetic held shutdown turn';
    const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: content });
    held.allowAbort();
    const chatId = fixture.newChatId();
    const cursor = fixture.client.markEvents();
    await fixture.client.startDirectChat({
      chatId, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi, content,
    });
    await held.received;
    await probe.hold(chatId, cursor);
    const abort = withTimeout(held.expectAbort(), PROBE_WATCHDOG_MS,
      () => 'Shutdown did not abort the active turn while settings discovery was held');
    await Promise.all([abort.then(() => probe.release()), probe.stop()]);
  });
}, 30_000);

test.skipIf(process.platform === 'win32')('shutdown abandons a held Local settings probe when no turn is running', async () => {
  await withSettingsProbe('shutdown-idle-settings', async (fixture, probe) => {
    const chatId = fixture.newChatId();
    const cursor = fixture.client.markEvents();
    const turn = await fixture.client.startDirectChat({
      chatId, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi,
      content: 'Synthetic completed shutdown turn',
    });
    const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, { afterIndex: cursor });
    expect(terminal.type).toBe('agent-run-finished');
    await fixture.client.waitForProcessing(chatId, false, { afterIndex: cursor });
    await probe.hold(chatId, cursor);
    await withTimeout(probe.stop(), PROBE_WATCHDOG_MS,
      () => 'Idle shutdown did not finish while settings discovery was held');
    probe.assertHeld();
  });
}, 30_000);
