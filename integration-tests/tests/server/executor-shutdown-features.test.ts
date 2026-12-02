import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';

const SHUTDOWN_BUDGET_MS = 3000;

interface SettingsProbe {
  hold(chatId: string, cursor: number): Promise<void>;
  release(): Promise<void>;
}

async function withSettingsProbe(
  name: string,
  run: (fixture: IntegrationFixture, probe: SettingsProbe) => Promise<void>,
): Promise<void> {
  const serverEnvironment: Record<string, string> = {};
  await withIntegrationFixture(name, async (fixture) => {
    const root = fixture.dirs.root;
    const release = () => writeFile(join(root, 'probe-release'), '');
    try {
      await run(fixture, {
        async hold(chatId, cursor) {
          await fixture.client.waitForStartupPreferences();
          await fixture.client.waitForEvent(
            (event) => event.type === 'settings-changed',
            'initial chat settings published',
            { afterIndex: cursor },
          );
          await writeFile(join(root, 'probe-armed'), '');
          await fixture.client.put('/api/v1/chats/pin', { chatId, isPinned: true });
          const deadline = performance.now() + 5000;
          while (!await Bun.file(join(root, 'probe-entered')).exists()) {
            if (performance.now() >= deadline) throw new Error('The settings snapshot never started Local model discovery');
            await Bun.sleep(20);
          }
        },
        release,
      });
    } finally {
      await release();
    }
  }, {
    executionBackend: 'remote-executor-dials',
    serverEnvironment,
    executorEnvironment: { GARCON_ANTIGRAVITY_BINARY: '/does-not-exist/agy' },
    async prepareControllerWorkspace(dirs) {
      const binary = join(dirs.root, 'probe-agy');
      serverEnvironment.GARCON_ANTIGRAVITY_BINARY = binary;
      // The pin must trigger real Local discovery without using a live provider.
      await writeFile(binary, `#!/bin/sh
set -eu
root="\${0%/*}"
if [ "\${1:-}" = models ] && [ -f "$root/probe-armed" ]; then
  : > "$root/probe-entered"
  i=0
  while [ -d "$root" ] && [ ! -f "$root/probe-release" ] && [ "$i" -lt 300 ]; do
    sleep 0.025
    i=$((i + 1))
  done
fi
echo 'Synthetic model listing unavailable' >&2
exit 1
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
    const start = performance.now();
    const abort = held.expectAbort().then(async () => {
      const elapsed = performance.now() - start;
      await probe.release();
      return elapsed;
    });
    const [elapsed] = await Promise.all([abort, fixture.garcon.stop()]);
    expect(elapsed).toBeLessThan(SHUTDOWN_BUDGET_MS);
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
    const start = performance.now();
    await fixture.garcon.stop();
    expect(performance.now() - start).toBeLessThan(SHUTDOWN_BUDGET_MS);
  });
}, 30_000);
