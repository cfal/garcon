import { expect, test } from 'bun:test';
import { existsSync, watch } from 'node:fs';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { SettingsChangedMessage } from '../../../contract/ws-events.js';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';

const PROBE_WATCHDOG_MS = 8_000;

interface SettingsProbe {
  hold(cursor: number): Promise<void>;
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
    const releasePath = join(root, 'probe-release');
    const release = () => writeFile(releasePath, '');
    const assertHeld = () => {
      if (existsSync(releasePath) || existsSync(returnedPath)) {
        throw new Error('Effective generation probe was not held through the shutdown checkpoint');
      }
    };
    let stopping: Promise<void> | undefined;
    let request: Promise<Response> | undefined;
    try {
      await run(fixture, {
        async hold(cursor) {
          await fixture.client.waitForStartupPreferences();
          const startupRevision = fixture.setupSettingsVersion + 1;
          await fixture.client.waitForEvent(
            (event): event is SettingsChangedMessage => event.type === 'settings-changed' && event.settings.version === startupRevision,
            `startup settings revision ${startupRevision}`,
            { afterIndex: cursor },
          );
          const entered = new Deferred<void>();
          const checkEntered = () => {
            if (existsSync(enteredPath)) entered.resolve();
          };
          const watcher = watch(root, checkEntered);
          try {
            await writeFile(armedPath, '');
            request = fixture.client.fetch('/api/v1/app/generation/effective');
            const settled = request.then(
              response => { throw new Error(`Effective generation GET returned HTTP ${response.status} before shutdown`); },
              error => { throw new Error('Effective generation GET failed before shutdown', { cause: error }); },
            );
            checkEntered();
            await withTimeout(Promise.race([entered.promise, settled]), PROBE_WATCHDOG_MS,
              () => 'Effective generation GET never entered the controller-Local Amp probe');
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
        stop() {
          if (!stopping) {
            expect(fixture.garcon.isRunning).toBe(true);
            stopping = fixture.garcon.stop();
          }
          return stopping;
        },
      });
      await fixture.client.close();
    } finally {
      await release();
      await stopping?.catch(() => undefined);
      await request?.catch(() => undefined);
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
import { existsSync, watch, writeFileSync } from 'node:fs';
const marker = name => new URL('probe-' + name, import.meta.url);
if (process.argv[2] === 'usage' && existsSync(marker('armed'))) {
  try {
    await new Promise(resolve => {
      const released = () => {
        if (!existsSync(marker('release'))) return;
        watcher.close();
        resolve();
      };
      const watcher = watch(new URL('.', import.meta.url), released);
      writeFileSync(marker('entered'), '', { flag: 'wx' });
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

test.skipIf(process.platform === 'win32')('shutdown aborts an active turn while the Local generation GET is held', async () => {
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
    await probe.hold(cursor);
    const abort = withTimeout(held.expectAbort(), PROBE_WATCHDOG_MS,
      () => 'Shutdown did not abort the active turn while the Local generation GET was held');
    await Promise.all([abort.then(() => probe.release()), probe.stop()]);
  });
}, 30_000);

test.skipIf(process.platform === 'win32')('idle shutdown exits while the Local generation GET is held', async () => {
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
    await probe.hold(cursor);
    await withTimeout(probe.stop(), PROBE_WATCHDOG_MS,
      () => 'Idle shutdown did not finish while the Local generation GET was held');
    expect(fixture.garcon.isRunning).toBe(false);
    probe.assertHeld();
  });
}, 30_000);
