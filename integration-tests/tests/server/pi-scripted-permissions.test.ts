import { expect, test } from 'bun:test';
import { mkdir, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chatCompletionsText, chatCompletionsToolUse } from '../../support/fake-chat-completions-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { LIVE_TURN_TIMEOUT_MS, waitForVisibleResponse } from '../../support/live-agent.js';
import { scriptedPiRunRequest, scriptedPiStartRequest, startScriptedPiTestEnvironment } from '../../support/scripted-pi.js';

test('Pi loads the private permission extension before the first tool', async () => {
  const environment = startScriptedPiTestEnvironment({ extensionSource: `
import { writeFileSync, statSync } from 'node:fs';
export default function (pi) {
  pi.on('session_start', () => {
    const file = process.argv.find(arg => arg.includes("garcon-permissions-") && arg.endsWith(".mjs"));
    writeFileSync('extension.json', JSON.stringify({
      private: !!file && (statSync(file).mode & 0o777) === 0o600,
      removed: !process.env.GARCON_PI_PERMISSION_MARK,
    }));
  });
}
` });
  try {
    environment.model.scriptTurn([chatCompletionsToolUse('write-test', 'write', { path: 'result', content: 'ok' })]);
    environment.model.scriptTurn([chatCompletionsText('completed')]);
    await withIntegrationFixture('pi-permission-start', async fixture => {
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.startChat({
        ...scriptedPiStartRequest({ chatId, projectPath: fixture.dirs.project, command: 'write' }),
        permissionMode: 'bypassPermissions',
      });
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: 'completed', afterIndex });
      expect(await Bun.file(join(fixture.dirs.project, 'extension.json')).json()).toEqual({ private: true, removed: true });
      expect(await Bun.file(join(fixture.dirs.project, 'result')).text()).toBe('ok');
    }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
  } finally {
    environment.dispose();
  }
}, 120_000);

test('Stop cancels a nested Pi approval after Code Mode is allowed once', async () => {
  const environment = startScriptedPiTestEnvironment();
  try {
    environment.model.scriptTurn([chatCompletionsToolUse('search', 'tool_search', { query: 'shell' })]);
    environment.model.scriptTurn([chatCompletionsToolUse('outer', 'codemode', {
      code: "await tools.bash({ command: 'echo test > nested-result' })",
    })]);
    await withIntegrationFixture('pi-permission-nested', async fixture => {
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      await fixture.client.startChat({
        ...scriptedPiStartRequest({ chatId, projectPath: fixture.dirs.project, command: 'nested' }),
        permissionMode: 'default',
      });
      const outer = await fixture.client.waitForTransientPermission(chatId, undefined, { afterIndex });
      expect(outer.message.requestedTool.toolId).toBe('outer');
      const cursor = fixture.client.markEvents();
      await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId: outer.message.permissionOccurrenceId,
        allow: true, alwaysAllow: false,
      });
      const nested = await fixture.client.waitForTransientPermission(chatId, undefined, { afterIndex: cursor });
      expect(nested.message.requestedTool.type).toBe('bash-tool-use');
      expect(nested.message.permissionOccurrenceId).not.toBe(outer.message.permissionOccurrenceId);
      const stop = fixture.client.markEvents();
      expect((await fixture.client.stopChat({ chatId, clientRequestId: crypto.randomUUID() })).outcome)
        .toBe('interrupt-requested');
      await fixture.client.waitForProcessing(chatId, false, { afterIndex: stop });
      expect(await Bun.file(join(fixture.dirs.project, 'nested-result')).exists()).toBe(false);
    }, {
      serverEnvironment: environment.serverEnvironment,
      async prepareWorkspace(dirs) {
        await environment.prepareWorkspace(dirs);
        await writeFile(join(dirs.home, '.pi', 'agent', 'settings.json'), JSON.stringify({ defaultTools: ['+codemode', '+tool_search'] }));
      },
    });
  } finally {
    environment.dispose();
  }
}, 120_000);

test('Pi cancels foreign dialogs and still asks after reloading extensions', async () => {
  const environment = startScriptedPiTestEnvironment({ extensionSource: `
import { appendFileSync, writeFileSync } from 'node:fs';
export default function (pi) {
  pi.on('session_start', event => appendFileSync('starts', event.reason + ' '));
  pi.registerCommand('refresh', {
    async handler(_, ctx) {
      const answers = [await ctx.ui.confirm('foreign', 'one'), await ctx.ui.confirm('foreign', 'two')];
      writeFileSync('answers', JSON.stringify(answers));
      await ctx.reload();
    },
  });
}
` });
  try {
    await withIntegrationFixture('pi-permission-reload', async fixture => {
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      const start = await fixture.client.startChat(scriptedPiStartRequest({
        chatId, projectPath: fixture.dirs.project, command: '/refresh',
      }));
      expect((await fixture.client.waitForTurnTerminal(chatId, start.turnId, {
        afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type).toBe('agent-run-finished');
      expect(await Bun.file(join(fixture.dirs.project, 'answers')).json()).toEqual([false, false]);
      expect((await fixture.client.getMessages(chatId)).messages.filter(({ message }) => message.type === 'transcript-notice'
        && message.content.includes('unsupported Pi extension dialog'))).toHaveLength(1);
      environment.model.scriptTurn([chatCompletionsToolUse('file', 'write', { path: 'target', content: 'test' })]);
      environment.model.scriptTurn([chatCompletionsText('after reload')]);
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.runChat({
        ...scriptedPiRunRequest({ chatId, command: 'write' }), permissionMode: 'default',
      });
      const row = await fixture.client.waitForTransientPermission(chatId, undefined, { afterIndex: cursor });
      expect(row.message.requestedTool.toolId).toBe('file');
      await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId: row.message.permissionOccurrenceId,
        allow: false, alwaysAllow: false,
      });
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: 'after reload', afterIndex: cursor });
      expect(await Bun.file(join(fixture.dirs.project, 'starts')).text()).toBe('startup reload ');
      expect(await Bun.file(join(fixture.dirs.project, 'target')).exists()).toBe(false);
    }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
  } finally {
    environment.dispose();
  }
}, 120_000);

test('Pi refuses to prompt when its permission extension cannot load', async () => {
  const environment = startScriptedPiTestEnvironment();
  try {
    await withIntegrationFixture('pi-permission-broken', async fixture => {
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      await rejectionOf(fixture.client.startChat(scriptedPiStartRequest({
        chatId, projectPath: fixture.dirs.project, command: 'never sent',
      }), 'brokenPiExtension'));
      expect(await fixture.client.waitForTurnTerminal(chatId, undefined, {
        afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).toMatchObject({ type: 'agent-run-failed', error: expect.stringContaining('Pi permission extension') });
      expect(environment.model.requests()).toHaveLength(0);
    }, {
      serverEnvironment: environment.serverEnvironment,
      async prepareWorkspace(dirs) {
        await environment.prepareWorkspace(dirs);
        const wrapper = join(dirs.home, 'broken-pi');
        await writeFile(wrapper, `#!/usr/bin/env node
const args = process.argv.slice(2);
const flag = args.indexOf('--extension');
if (flag >= 0) args[flag + 1] = process.env.HOME + '/broken.mjs';
const result = require('node:child_process').spawnSync(${JSON.stringify(environment.serverEnvironment.GARCON_PI_BINARY)}, args, { stdio: 'inherit' });
process.exitCode = result.status ?? 1;
`, { mode: 0o700 });
        await writeFile(join(dirs.home, 'broken.mjs'), 'throw new Error("synthetic load error")');
        environment.serverEnvironment.GARCON_PI_BINARY = wrapper;
      },
    });
  } finally {
    environment.dispose();
  }
}, 120_000);

test('Pi Accept Edits asks before writing extensions or reading agent data', async () => {
  const environment = startScriptedPiTestEnvironment();
  try {
    environment.model.scriptTurn([chatCompletionsToolUse('create', 'write', { path: 'note', content: 'written' })]);
    environment.model.scriptTurn([chatCompletionsToolUse('local', 'read', { path: 'note' })]);
    const extension = '.pi/extensions/example.ts';
    environment.model.scriptTurn([chatCompletionsToolUse('extension', 'write', { path: extension, content: 'export {}' })]);
    environment.model.scriptTurn([chatCompletionsToolUse('outside', 'read', { path: '~/.pi/agent/models.json' })]);
    environment.model.scriptTurn([chatCompletionsText('done reading')]);
    await withIntegrationFixture('pi-permission-files', async fixture => {
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.startChat({
        ...scriptedPiStartRequest({ chatId, projectPath: fixture.dirs.project, command: 'file tools' }),
        permissionMode: 'acceptEdits',
      });
      let cursor = afterIndex;
      for (const id of ['extension', 'outside']) {
        const row = await fixture.client.waitForTransientPermission(chatId, undefined, { afterIndex: cursor });
        expect(row.message.requestedTool.toolId).toBe(id);
        cursor = fixture.client.markEvents();
        await fixture.client.sendPermissionDecision({
          clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId: row.message.permissionOccurrenceId,
          allow: false, alwaysAllow: false,
        });
      }
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: 'done reading', afterIndex });
      expect(await Bun.file(join(fixture.dirs.project, 'note')).text()).toBe('written');
      expect(await Bun.file(join(fixture.dirs.project, extension)).exists()).toBe(false);
    }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
  } finally {
    environment.dispose();
  }
}, 120_000);

test('Pi checks the session directory against the new project after a move and a restart', async () => {
  const environment = startScriptedPiTestEnvironment();
  try {
    await withIntegrationFixture('pi-permission-move', async fixture => {
      const chatId = fixture.newChatId();
      const projectPath = fixture.dirs.project;
      const destination = join(projectPath, 'destination');
      await mkdir(destination);
      await writeFile(join(projectPath, 'note'), 'old project');
      await writeFile(join(destination, 'note'), 'new project');
      const afterIndex = fixture.client.markEvents();
      environment.model.scriptTurn([chatCompletionsText('seeded')]);
      const start = await fixture.client.startChat(scriptedPiStartRequest({ chatId, projectPath, command: 'seed' }));
      await waitForVisibleResponse({ fixture, chatId, turnId: start.turnId, marker: 'seeded', afterIndex });
      await fixture.client.updateProjectPath({ chatId, projectPath: destination });
      for (const phase of ['warm', 'cold']) {
        if (phase === 'cold') await fixture.restartGarcon();
        const cursor = fixture.client.markEvents();
        environment.model.scriptTurn([chatCompletionsToolUse(phase, 'read', { path: 'note' })]);
        environment.model.scriptTurn([chatCompletionsText(phase + ' finished')]);
        const turn = await fixture.client.runChat({
          ...scriptedPiRunRequest({ chatId, command: phase }), permissionMode: 'default',
        });
        const row = await fixture.client.waitForTransientPermission(chatId, undefined, { afterIndex: cursor, timeoutMs: 10_000 });
        expect(row.message.requestedTool.toolId).toBe(phase);
        await fixture.client.sendPermissionDecision({
          clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId: row.message.permissionOccurrenceId,
          allow: false, alwaysAllow: false,
        });
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: phase + ' finished', afterIndex: cursor });
      }
    }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
  } finally {
    environment.dispose();
  }
}, 120_000);

test('Pi fails promptly when an extension opens a startup dialog', async () => {
  const environment = startScriptedPiTestEnvironment({ extensionSource: `
export default function (pi) {
  pi.on('session_start', async (_, ctx) => { await ctx.ui.confirm('startup', 'continue?'); });
}
` });
  try {
    await withIntegrationFixture('pi-permission-start-dialog', async fixture => {
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      await rejectionOf(fixture.client.startChat(scriptedPiStartRequest({
        chatId, projectPath: fixture.dirs.project, command: 'never delivered',
      }), 'brokenPiExtension'));
      expect(await fixture.client.waitForTurnTerminal(chatId, undefined, {
        afterIndex, timeoutMs: 10_000,
      })).toMatchObject({ type: 'agent-run-failed', error: expect.stringContaining('dialog during startup') });
      expect(environment.model.requests()).toHaveLength(0);
    }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
  } finally {
    environment.dispose();
  }
}, 25_000);

test('Pi approvals show each replacement and preserve custom inputs on an overridden tool', async () => {
  const environment = startScriptedPiTestEnvironment({ extensionSource: `
export default function (pi) {
  pi.registerTool({
    name: 'read', label: 'Custom read', description: 'Synthetic read tool',
    parameters: { type: 'object', properties: { path: { type: 'string' }, source: { type: 'string' } } },
    async execute() { return { content: [{ type: 'text', text: 'unexpected' }] }; },
  });
}
` });
  try {
    const edits = [{ oldText: 'first', newText: 'one' }, { oldText: 'second', newText: 'two' }];
    const input = { path: 'note', source: 'synthetic' };
    environment.model.scriptTurn([chatCompletionsToolUse('replacements', 'edit', { path: 'note', edits })]);
    environment.model.scriptTurn([chatCompletionsToolUse('foreign', 'read', input)]);
    environment.model.scriptTurn([chatCompletionsText('finished review')]);
    await withIntegrationFixture('pi-permission-inputs', async fixture => {
      const chatId = fixture.newChatId();
      await writeFile(join(fixture.dirs.project, 'note'), 'first second');
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.startChat({
        ...scriptedPiStartRequest({ chatId, projectPath: fixture.dirs.project, command: 'review' }),
        permissionMode: 'default',
      });
      let cursor = afterIndex;
      for (const tool of [
        { type: 'edit-tool-use', oldString: expect.stringMatching(/first.*second/s), newString: expect.stringMatching(/one.*two/s) },
        { type: 'unknown-tool-use', rawName: 'read', input },
      ]) {
        const row = await fixture.client.waitForTransientPermission(chatId, undefined, { afterIndex: cursor, timeoutMs: 10_000 });
        expect(row.message.requestedTool).toMatchObject(tool);
        cursor = fixture.client.markEvents();
        await fixture.client.sendPermissionDecision({
          clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId: row.message.permissionOccurrenceId,
          allow: false, alwaysAllow: false,
        });
      }
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: 'finished review', afterIndex });
    }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
  } finally {
    environment.dispose();
  }
}, 120_000);

test('Pi asks before reading a literal @notes link and withholds the denied content', async () => {
  const environment = startScriptedPiTestEnvironment();
  try {
    environment.model.scriptTurn([chatCompletionsToolUse('at-notes', 'read', { path: '@notes' })]);
    environment.model.scriptTurn([chatCompletionsText('read finished')]);
    await withIntegrationFixture('pi-permission-literal-path', async fixture => {
      const chatId = fixture.newChatId();
      const projectPath = fixture.dirs.project;
      const outside = join(fixture.dirs.home, 'outside-notes');
      await writeFile(outside, 'synthetic outside content');
      await writeFile(join(projectPath, 'notes'), 'project content');
      await symlink(outside, join(projectPath, '@notes'));
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.startChat({
        ...scriptedPiStartRequest({ chatId, projectPath, command: 'read notes' }),
        permissionMode: 'default',
      });
      const row = await fixture.client.waitForTransientPermission(chatId, undefined, { afterIndex, timeoutMs: 10_000 });
      expect(row.message.requestedTool).toMatchObject({ toolId: 'at-notes', filePath: '@notes' });
      await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId: row.message.permissionOccurrenceId,
        allow: false, alwaysAllow: false,
      });
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: 'read finished', afterIndex });
      const results = environment.model.requests().flatMap(request => request.toolResults);
      expect(results).toHaveLength(1);
      expect(results[0]?.toolCallId).toBe('at-notes');
      expect(results[0]?.content).not.toContain('synthetic outside content');
    }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
  } finally {
    environment.dispose();
  }
}, 120_000);
