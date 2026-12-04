import { expect, test } from 'bun:test';
import { existsSync, watch } from 'node:fs';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { SetChatOrderStateResponse } from '../../../contract/chat-order-contracts.js';
import type { ChatListRefreshRequestedMessage, SettingsChangedMessage } from '../../../contract/ws-events.js';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';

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
    const armedPath = join(root, 'probe-armed');
    const returnedPath = join(root, 'probe-returned');
    const release = () => writeFile(join(root, 'probe-release'), '');
    const assertHeld = () => {
      if (existsSync(returnedPath)) throw new Error('Settings discovery returned before the fixture released it');
    };
    let stopping: Promise<void> | undefined;
    let pinRevision: number | undefined;
    const assertPinUnpublished = () => {
      if (fixture.client.events().some(event => event.type === 'settings-changed' && event.settings.version === pinRevision)) {
        throw new Error(`Pin revision ${pinRevision} reached the socket despite the held settings probe`);
      }
    };
    try {
      await run(fixture, {
        async hold(chatId, cursor) {
          await fixture.client.waitForStartupPreferences();
          const startupRevision = fixture.setupSettingsVersion + 1;
          await fixture.client.waitForEvent(
            (event): event is SettingsChangedMessage => event.type === 'settings-changed' && event.settings.version === startupRevision,
            `startup settings revision ${startupRevision}`,
            { afterIndex: cursor },
          );
          pinRevision = startupRevision + 1;
          const pin = { chatId, revision: pinRevision };
          const entered = new Deferred<void>();
          const checkEntered = () => {
            if (existsSync(enteredPath)) entered.resolve();
          };
          const watcher = watch(root, checkEntered);
          try {
            await writeFile(armedPath, JSON.stringify(pin));
            const pinCursor = fixture.client.markEvents();
            const result = await fixture.client.put<SetChatOrderStateResponse>('/api/v1/chats/pin', { chatId, isPinned: true });
            expect(result).toMatchObject({ chatId, isPinned: true, changed: true });
            checkEntered();
            await withTimeout(entered.promise, PROBE_WATCHDOG_MS,
              () => `Pin revision ${pin.revision} never started the Local settings probe`);
            const observed = JSON.parse(await readFile(enteredPath, 'utf8'));
            expect(observed).toEqual(pin);
            await fixture.client.waitForEvent(
              (event): event is ChatListRefreshRequestedMessage =>
                event.type === 'chat-list-refresh-requested' && event.chatId === chatId && event.reason === 'pinned-toggled',
              'pin invalidation',
              { afterIndex: pinCursor },
            );
            assertHeld();
            assertPinUnpublished();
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
      await fixture.client.close();
      assertPinUnpublished();
    } finally {
      await release();
      await stopping?.catch(() => undefined);
    }
  }, {
    executionBackend: 'remote-executor-dials',
    serverEnvironment,
    executorEnvironment: { AMP_BINARY: '/does-not-exist/amp' },
    async prepareControllerWorkspace(dirs) {
      const binary = join(dirs.root, 'probe-amp');
      serverEnvironment.AMP_BINARY = binary;
      // Auto generation consults Amp auth, but a signed-out result leaves the settings projection unchanged.
      await writeFile(binary, `#!${process.execPath}
import { existsSync, readFileSync, renameSync, watch, writeFileSync } from 'node:fs';
const marker = name => new URL('probe-' + name, import.meta.url);
if (process.argv[2] === 'usage' && existsSync(marker('armed'))) {
  const { chatId, revision } = JSON.parse(readFileSync(marker('armed'), 'utf8'));
  const settings = JSON.parse(readFileSync(${JSON.stringify(join(dirs.workspace, 'project-settings.json'))}, 'utf8'));
  if (settings.remoteSettingsVersion !== revision || !settings.pinnedChatIds.includes(chatId)) process.exit(1);
  try {
    await new Promise(resolve => {
      const released = () => {
        if (!existsSync(marker('release'))) return;
        watcher.close();
        resolve();
      };
      const watcher = watch(new URL('.', import.meta.url), released);
      const entry = marker('entered-' + process.pid);
      writeFileSync(entry, JSON.stringify({ chatId, revision }));
      renameSync(entry, marker('entered'));
      released();
    });
  } finally {
    writeFileSync(marker('returned'), '');
  }
}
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
