import { afterEach, expect, test } from 'bun:test';
import { readFile, symlink, unlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { reusableListenPort } from '../../support/execution-backend.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { waitForVisibleResponse } from '../../support/live-agent.js';
import {
  OPENCODE_BINARY, OPENCODE_VERSION, openCodePaths, scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';

let active: ReturnType<typeof startScriptedOpenCodeTestEnvironment> | undefined;
afterEach(() => {
  active?.dispose();
  active = undefined;
});

test.skipIf(process.platform !== 'linux')('the pinned CLI starts a shared service and Garcon reattaches after restart', async () => {
  const environment = startScriptedOpenCodeTestEnvironment();
  active = environment;
  await withIntegrationFixture('opencode-real-service', async fixture => {
    const registration = join(openCodePaths(fixture.executionDirs).xdgState, 'opencode', 'service.json');
    const identity = async () => {
      const { id, pid, version } = JSON.parse(await readFile(registration, 'utf8'));
      expect(version).toBe(OPENCODE_VERSION);
      expect(pid).toBeGreaterThan(1);
      expect(id).toBeTruthy();
      return { id, pid };
    };
    const run = async (marker: string) => {
      environment.model.scriptTurn([chatCompletionsText(marker)]);
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: 'Synthetic service request',
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker, afterIndex });
    };
    await run('FIRST_RESPONSE');
    const first = await identity();
    await fixture.restartGarcon({ beforeStart: async () => { expect(await identity()).toEqual(first); } });
    await run('SECOND_RESPONSE');
    expect(await identity()).toEqual(first);
    environment.model.assertSettled();
  }, {
    ...environment,
    async prepareWorkspace(directories) {
      await environment.prepareWorkspace(directories);
      const paths = openCodePaths(directories);
      await writeFile(join(paths.globalConfig, 'service.json'), JSON.stringify({
        hostname: '127.0.0.1', port: await reusableListenPort(),
      }), { mode: 0o600 });
      const shim = join(paths.bin, 'opencode');
      await unlink(shim);
      await symlink(OPENCODE_BINARY, shim);
    },
    async afterGarconStop(directories) {
      const env = environment.resolveServerEnvironment(directories);
      const file = join(openCodePaths(directories).xdgState, 'opencode', 'service.json');
      if (await Bun.file(file).exists()) {
        const stop = Bun.spawn([OPENCODE_BINARY, 'service', 'stop'], {
          env, cwd: directories.home, stdin: 'ignore', stdout: 'ignore', stderr: 'ignore',
        });
        expect(await stop.exited).toBe(0);
      }
      await environment.afterGarconStop(directories);
    },
  });
}, 120_000);
