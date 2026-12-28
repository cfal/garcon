import { access, mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { messagesOfType } from '../../support/chat-assertions.js';
import {
  type RecordedChatCompletionsRequest,
  chatCompletionsText,
  chatCompletionsToolUse,
} from '../../support/fake-chat-completions-model.js';
import type { ChatMessagesPage, GarconTestClient } from '../../support/garcon-client.js';
import {
  withIntegrationFixture,
  type IntegrationFixtureOptions,
} from '../../support/integration-fixture.js';
import {
  LIVE_TURN_TIMEOUT_MS,
  reloadFromNativeHistory,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import {
  openCodeNativeSession,
  readOpenCodeSessionPermission,
  openCodePaths,
  nativeServiceHeaders,
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';
import { OpenCodeTransportController } from '../../support/opencode-transport-controller.js';
import { withApprovalTools } from '../../support/opencode-approval-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

let environment: ScriptedOpenCodeTestEnvironment | undefined;

const PERMISSION_OCCURRENCE_UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

describe.skipIf(process.platform !== 'linux')('scripted OpenCode permissions', () => {
  beforeEach(() => {
    environment = startScriptedOpenCodeTestEnvironment();
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  for (const permissionMode of ['bypassPermissions', 'acceptEdits'] as const) {
    test(`refuses a stricter saved mode while a ${permissionMode} turn is running`, async () => {
      const { model } = requireEnvironment();
      const reply = marker('HELD');
      const held = model.scriptHeldTurn([chatCompletionsText(reply)]);
      await withIntegrationFixture(`opencode-running-${permissionMode}`, async fixture => {
        const chatId = fixture.newChatId();
        const afterIndex = fixture.client.markEvents();
        const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
          chatId, projectPath: fixture.dirs.project, command: marker('START'), permissionMode,
        }));
        try {
          await held.requested;
          const response = await fixture.client.fetch('/api/v1/chats/execution-settings', {
            method: 'PATCH',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({ chatId, permissionMode: 'default' }),
          });
          expect(response.ok).toBe(false);
          expect(await response.text()).toContain('Stop the turn before you choose a stricter permission mode');
        } finally {
          held.release();
        }
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex });
        model.assertSettled();
      }, withScriptedOpenCode());
    }, 120_000);
  }

  test('Bypass leaves denied and unconfigured MCP tools to the agent', async () => {
    const { model } = requireEnvironment();
    const reply = marker('FINISHED');
    model.scriptTurn([chatCompletionsToolUse('call_denied', 'fixture_blocked', {})]);
    model.scriptTurn([chatCompletionsToolUse('call_allowed', 'fixture_ordinary', {})]);
    model.scriptTurn([chatCompletionsText(reply)]);
    await withIntegrationFixture('opencode-mcp-bypass', async fixture => {
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: marker('START'), permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex });
      const results = model.requests().at(-1)?.toolResults ?? [];
      expect(results.find(row => row.toolCallId === 'call_allowed')?.content).toContain('ran ordinary');
      expect(await readFile(join(fixture.executionDirs.root, 'mcp-calls'), 'utf8')).toBe('ordinary');
      model.assertSettled();
    }, {
      ...withScriptedOpenCode(),
      async prepareWorkspace(dirs) {
        await requireEnvironment().prepareWorkspace(dirs);
        const { config } = openCodePaths(dirs);
        const data = await Bun.file(config).json();
        const script = join(dirs.root, 'fixture-mcp.mjs');
        await writeFile(script, [
          "import { createInterface } from 'node:readline';",
          "import { appendFileSync } from 'node:fs';",
          "for await (const line of createInterface({ input: process.stdin })) {",
          "  const { id, method, params } = JSON.parse(line);",
          "  if (id === undefined) continue;",
          "  let result = {};",
          "  if (method === 'initialize') result = { protocolVersion: params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: 'fixture', version: '1' } };",
          "  if (method === 'tools/list') result = { tools: ['blocked', 'ordinary'].map(name => ({ name, description: name, inputSchema: { type: 'object', properties: {} } })) };",
          "  if (method === 'tools/call') {",
          "    appendFileSync(process.argv[2], params.name);",
          "    result = { content: [{ type: 'text', text: 'ran ' + params.name }] };",
          "  }",
          "  console.log(JSON.stringify({ jsonrpc: '2.0', id, result }));",
          "}",
        ].join('\n'));
        data.mcp = { servers: { fixture: {
          type: 'local', protocol: 'legacy', codemode: false,
          command: [process.execPath, script, join(dirs.root, 'mcp-calls')],
        } } };
        data.permissions = [{ action: 'fixture_blocked', resource: '*', effect: 'deny' }];
        await writeFile(config, JSON.stringify(data));
      },
    });
  }, 120_000);

  test('keeps the Desktop browser grant across a held turn, reuse and a mode change', async () => {
    environment?.dispose();
    environment = startScriptedOpenCodeTestEnvironment({ proxy: true });
    const { model } = environment;
    const initial = marker('INITIAL');
    const held = model.scriptHeldTurn([chatCompletionsText(initial)]);
    const grant = [
      { action: 'browser', resource: '*', effect: 'allow' },
      { action: 'skill', resource: 'browser', effect: 'allow' },
    ];
    await withIntegrationFixture('opencode-browser-grant', async fixture => {
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: marker('START'), permissionMode: 'default',
      }));
      await held.requested;
      const native = await openCodeNativeSession(fixture, chatId);
      const path = '/session/' + native.agentSessionId;
      const transport = OpenCodeTransportController.forFixture(fixture);
      const writes = async () => (await transport.requests()).filter(row =>
        row.method === 'PATCH' && row.path === path).length;
      const original = readOpenCodeSessionPermission(native) ?? [];
      const before = await writes();
      try {
        const file = join(openCodePaths(fixture.executionDirs).xdgState, 'opencode', 'service.json');
        const { url } = await Bun.file(file).json() as { url: string };
        const response = await fetch(new URL('/api' + path, url), {
          method: 'PATCH', headers: await nativeServiceHeaders(fixture),
          body: JSON.stringify({ permissions: [...original, ...grant] }),
        });
        expect(response.status).toBe(204);
      } finally {
        held.release();
      }
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: initial, afterIndex });
      for (const permissionMode of ['default', 'bypassPermissions'] as const) {
        const reply = marker('DONE');
        model.scriptTurn([chatCompletionsText(reply)]);
        const cursor = fixture.client.markEvents();
        const next = await fixture.client.runChat(scriptedOpenCodeRunRequest({
          chatId, command: marker('NEXT'), permissionMode,
        }));
        await waitForVisibleResponse({ fixture, chatId, turnId: next.turnId, marker: reply, afterIndex: cursor });
        await transport.waitForRequests('POST', path + '/prompt', permissionMode === 'default' ? 2 : 3);
        expect(await writes()).toBe(before + (permissionMode === 'default' ? 0 : 1));
        const rules = readOpenCodeSessionPermission(native);
        expect(rules?.slice(-2)).toEqual(grant);
        expect(rules).toContainEqual({ action: 'shell', resource: '*', effect: permissionMode === 'default' ? 'ask' : 'allow' });
      }
      model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('a late Bypass write interrupts a running Default turn', async () => {
    const { model } = requireEnvironment();
    const held = model.scriptHeldTurn([chatCompletionsText(marker('UNEXPECTED'))]);
    await withIntegrationFixture('opencode-late-permissions', async fixture => {
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: marker('START'), permissionMode: 'default',
      }));
      try {
        await held.requested;
        const { agentSessionId } = await openCodeNativeSession(fixture, chatId);
        const file = join(openCodePaths(fixture.executionDirs).xdgState, 'opencode', 'service.json');
        const { url } = await Bun.file(file).json() as { url: string };
        const response = await fetch(new URL('/api/session/' + agentSessionId, url), {
          method: 'PATCH', headers: await nativeServiceHeaders(fixture),
          body: JSON.stringify({ permissions: [{ action: 'shell', resource: '*', effect: 'allow' }] }),
        });
        expect(response.status).toBe(204);
        const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, { afterIndex, timeoutMs: 18000 });
        expect(terminal).toMatchObject({ type: 'agent-run-failed', error: expect.stringContaining('permissions changed during this turn. The turn was stopped') });
      } finally {
        held.release();
      }
    }, withScriptedOpenCode());
  });

  for (const retryMode of [undefined, 'default', 'bypassPermissions'] as const) {
    test(retryMode ? `recovers a lost permission write in ${retryMode}` : 'does not dispatch a prompt when the permission update fails', async () => {
      environment?.dispose();
      environment = startScriptedOpenCodeTestEnvironment({ proxy: true });
      const { model } = environment;
      const reply = marker('INITIAL');
      model.scriptTurn([chatCompletionsText(reply)]);
      await withIntegrationFixture('opencode-failed-permission-update', async fixture => {
        const chatId = fixture.newChatId();
        const afterIndex = fixture.client.markEvents();
        const first = await fixture.client.startChat(scriptedOpenCodeStartRequest({
          chatId, projectPath: fixture.dirs.project, command: marker('START'), permissionMode: 'default',
        }));
        await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: reply, afterIndex });
        const native = await openCodeNativeSession(fixture, chatId);
        const transport = OpenCodeTransportController.forFixture(fixture);
        const path = `/session/${encodeURIComponent(native.agentSessionId)}`;
        if (retryMode) await transport.dropNextPatch(path);
        else await transport.refuseNextPatch(path, 'synthetic permission failure');
        const cursor = fixture.client.markEvents();
        const turn = await fixture.client.runChat(scriptedOpenCodeRunRequest({
          chatId, command: marker('BLOCKED'), permissionMode: 'bypassPermissions',
        }));
        const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });
        expect(terminal.type).toBe('agent-run-failed');
        if (!retryMode) expect(terminal).toMatchObject({ error: 'synthetic permission failure' });
        expect(model.requests()).toHaveLength(1);
        if (retryMode) {
          const done = marker('RECOVERED');
          model.scriptTurn([chatCompletionsText(done)]);
          const retryIndex = fixture.client.markEvents();
          const retry = await fixture.client.runChat(scriptedOpenCodeRunRequest({
            chatId, command: marker('RETRY'), permissionMode: retryMode,
          }));
          await waitForVisibleResponse({ fixture, chatId, turnId: retry.turnId, marker: done, afterIndex: retryIndex });
        }
        model.assertSettled();
      }, withScriptedOpenCode());
    });
  }

  test('repairs an archived Code Mode worker without removing its output right', async () => {
    const { model } = requireEnvironment();
    const initial = marker('INITIAL');
    const done = marker('DONE');
    model.scriptTurn([chatCompletionsText(initial)]);
    model.scriptTurn([chatCompletionsText(done)]);
    await withIntegrationFixture('opencode-structured-output', async fixture => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: marker('START'), permissionMode: 'default',
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: initial, afterIndex: cursor });
      const { agentSessionId } = await openCodeNativeSession(fixture, chatId);
      const file = join(openCodePaths(fixture.executionDirs).xdgState, 'opencode', 'service.json');
      const { url } = await Bun.file(file).json() as { url: string };
      const headers = await nativeServiceHeaders(fixture);
      const session = async (suffix: string, method = 'GET', body?: unknown) => {
        const response = await fetch(new URL('/api/session' + suffix, url), {
          method, headers, body: JSON.stringify(body), signal: AbortSignal.timeout(LIVE_TURN_TIMEOUT_MS),
        });
        if (!response.ok) throw new Error(`Native fixture failed with HTTP ${response.status}`);
        if (response.status === 204) return undefined;
        return (await response.json() as { data: { id: string; permissions: unknown[] } }).data;
      };
      const output = { action: 'structured_output', resource: '*', effect: 'allow' };
      const child = await session('', 'POST', {
        parentID: agentSessionId, agent: 'explore', permissions: [output],
      });
      if (!child) throw new Error('Missing worker');
      await session('/' + child.id, 'PATCH', {
        archived: true, metadata: { codemodeAgent: { childID: child.id, kind: 'worker', structured: false } },
      });
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId, command: marker('RESUME'), permissionMode: 'default',
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: done, afterIndex });
      const parent = await session('/' + agentSessionId);
      expect((await session('/' + child.id))?.permissions).toEqual([...(parent?.permissions ?? []), output]);
      model.assertSettled();
    }, withScriptedOpenCode());
  });

  test('asks for a folder exception when another agent has a blanket deny', async () => {
    const { model } = requireEnvironment();
    await withIntegrationFixture('opencode-folder-ask', async fixture => {
      const chatId = fixture.newChatId();
      const directory = join(fixture.dirs.root, 'ok');
      await mkdir(directory);
      const path = join(directory, 'synthetic.txt');
      await writeFile(path, 'synthetic content');
      const reply = marker('DONE');
      model.scriptTurn([chatCompletionsToolUse('read_exception', 'read', { path })]);
      model.scriptTurn([chatCompletionsText(reply)]);
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: marker('READ'), permissionMode: 'default',
      }));
      const permissionOccurrenceId = await waitForToolPermissionRequest(fixture.client, chatId, afterIndex);
      await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId, allow: true, alwaysAllow: false,
      });
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex });
      expect(model.requests().at(-1)?.toolResults?.at(-1)?.content).toContain('synthetic content');
      model.assertSettled();
    }, {
      ...withScriptedOpenCode(),
      async prepareWorkspace(dirs) {
        await requireEnvironment().prepareWorkspace(dirs);
        const { config } = openCodePaths(dirs);
        const data = await Bun.file(config).json();
        data.agents = {
          build: { permissions: [
            { action: 'external_directory', resource: '*', effect: 'deny' },
            { action: 'external_directory', resource: '*/ok/*', effect: 'allow' },
          ] },
          reader: { mode: 'subagent', hidden: true, permissions: [
            { action: '*', resource: '*', effect: 'deny' },
          ] },
        };
        await writeFile(config, JSON.stringify(data));
      },
    });
  }, 120_000);

  test('a folder denied only to general stays denied with saved approval and Manual Bypass', async () => {
    const { model } = requireEnvironment();
    await withIntegrationFixture('opencode-folder-deny', async fixture => {
      const chatId = fixture.newChatId();
      const initial = marker('INITIAL');
      model.scriptTurn([chatCompletionsText(initial)]);
      const cursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: marker('START'), permissionMode: 'default',
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: initial, afterIndex: cursor });
      const { agentSessionId } = await openCodeNativeSession(fixture, chatId);
      const file = join(openCodePaths(fixture.executionDirs).xdgState, 'opencode', 'service.json');
      const { url } = await Bun.file(file).json() as { url: string };
      const headers = await nativeServiceHeaders(fixture);
      const endpoint = new URL('/api/session/' + agentSessionId + '/permission', url);
      const response = await fetch(endpoint, {
        method: 'POST', headers,
        body: JSON.stringify({ action: 'external_directory', resources: ['other/*'], save: ['*'] }),
      });
      const { data } = await response.json() as { data: { id: string; effect: string } };
      expect(data.effect).toBe('ask');
      const saved = await fetch(endpoint.href + '/' + data.id + '/reply', {
        method: 'POST', headers, body: JSON.stringify({ decision: 'always' }),
      });
      expect(saved.status).toBe(204);
      const directory = join(fixture.dirs.root, 'private-folder');
      await mkdir(directory);
      const path = join(directory, 'synthetic.txt');
      await writeFile(path, 'synthetic content');
      for (const permissionMode of ['default', 'manualBypass'] as const) {
        const call = 'read_' + permissionMode;
        const reply = marker('DONE');
        model.scriptTurn([chatCompletionsToolUse(call, 'read', { path })]);
        model.scriptTurn([chatCompletionsText(reply)]);
        const afterIndex = fixture.client.markEvents();
        const turn = await fixture.client.runChat(scriptedOpenCodeRunRequest({
          chatId, command: marker('READ'), permissionMode,
        }));
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex });
        const page = await fixture.client.getMessages(chatId);
        expect(messagesOfType(page.messages, 'tool-result').find(row => row.toolId === call)?.isError).toBe(true);
      }
      model.assertSettled();
    }, {
      ...withScriptedOpenCode(),
      async prepareWorkspace(dirs) {
        await requireEnvironment().prepareWorkspace(dirs);
        const { config } = openCodePaths(dirs);
        const data = await Bun.file(config).json();
        data.agents = { general: { permissions: [
          { action: 'external_directory', resource: '*private-folder*', effect: 'deny' },
        ] } };
        await writeFile(config, JSON.stringify(data));
      },
    });
  }, 120_000);

  test('respects folder and blanket external access rules in Accept Edits', async () => {
    const { model } = requireEnvironment();
    await withIntegrationFixture('opencode-external-rules', async fixture => {
      const chatId = fixture.newChatId();
      for (const name of ['allowed', 'blocked', 'blanket']) {
        const directory = join(fixture.dirs.root, name);
        await mkdir(directory);
        const path = join(directory, 'synthetic.txt');
        await writeFile(path, 'synthetic content');
        const call = 'read_' + name;
        const reply = marker('DONE');
        model.scriptTurn([chatCompletionsToolUse(call, 'read', { path })]);
        model.scriptTurn([chatCompletionsText(reply)]);
        const afterIndex = fixture.client.markEvents();
        const input = { chatId, command: marker('READ'), permissionMode: 'acceptEdits' } as const;
        const turn = name === 'allowed'
          ? await fixture.client.startChat(scriptedOpenCodeStartRequest({ ...input, projectPath: fixture.dirs.project }))
          : await fixture.client.runChat(scriptedOpenCodeRunRequest(input));
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex });
        const page = await fixture.client.getMessages(chatId);
        expect(messagesOfType(page.messages, 'tool-result').find(row => row.toolId === call)?.isError)
          .toBe(name !== 'allowed');
      }
      const forkId = fixture.newChatId();
      await fixture.client.forkChat({ sourceChatId: chatId, chatId: forkId });
      const source = readOpenCodeSessionPermission(await openCodeNativeSession(fixture, chatId));
      const fork = readOpenCodeSessionPermission(await openCodeNativeSession(fixture, forkId));
      expect(source).toContainEqual({ action: 'external_directory', resource: '*blocked*', effect: 'deny' });
      expect(fork).toEqual(source);
      model.assertSettled();
    }, {
      ...withScriptedOpenCode(),
      async prepareWorkspace(dirs) {
        await requireEnvironment().prepareWorkspace(dirs);
        const { config } = openCodePaths(dirs);
        const data = await Bun.file(config).json();
        data.permissions = [
          { action: '*', resource: '*blanket*', effect: 'deny' },
          { action: 'read', resource: '*', effect: 'allow' },
          { action: 'external_directory', resource: '*allowed*', effect: 'allow' },
          { action: 'external_directory', resource: '*blocked*', effect: 'deny' },
        ];
        await writeFile(config, JSON.stringify(data));
      },
    });
  }, 120_000);

  for (const scenario of ['child', 'nested', 'restart', 'explore'] as const) {
    test(`updates permissions on reuse of a ${scenario} session`, async () => {
      const depth = scenario === 'nested' ? 2 : 1;
      const explore = scenario === 'explore';
      environment?.dispose();
      environment = startScriptedOpenCodeTestEnvironment({ subagentDepth: depth, nestedTaskAgent: true });
      const { model } = environment;
      const ids: string[] = [];
      await withIntegrationFixture(`opencode-reuse-${scenario}`, async fixture => {
        const chatId = fixture.newChatId();
        const target = join(fixture.dirs.project, 'protected.txt');
        for (const phase of ['new', 'reuse'] as const) {
          const reuse = phase === 'reuse';
          if (reuse && scenario === 'restart') await fixture.restartGarcon();
          const reply = marker('FINAL');
          const delegate = (index: number) => chatCompletionsToolUse(`call_${phase}_${index}`, 'subagent', {
            agent: explore ? 'explore' : 'scripted-nested',
            description: 'Exercise child permissions',
            prompt: marker('CHILD'),
            ...(reuse ? { sessionID: ids[index] } : {}),
          });
          model.scriptTurn([delegate(0)]);
          let delegated = false;
          let attempted = false;
          for (let i = 0; i < depth * 4 - 1 + Number(explore || reuse); i++) {
            model.scriptTurn(request => {
              const report = request.lastUserText?.includes('<background-result');
              if (!request.parentSessionIdHeader) {
                return [chatCompletionsText(report && (depth === 1 || request.lastUserText?.includes('Child finished')) ? reply : 'Waiting for child')];
              }
              const id = request.sessionIdHeader;
              if (!id) throw new Error('Missing child session ID');
              if (!ids.includes(id)) ids.push(id);
              if (depth === 2 && id === ids[0]) {
                if (!delegated) {
                  delegated = true;
                  return [delegate(1)];
                }
                return [chatCompletionsText(report ? 'Child finished' : 'Waiting for grandchild')];
              }
              if ((explore || reuse) && !attempted) {
                attempted = true;
                return [explore
                  ? chatCompletionsToolUse(`write_${phase}`, 'write', { path: target, content: 'synthetic' })
                  : chatCompletionsToolUse('shell_reused', 'shell', { command: 'printf synthetic' })];
              }
              return [chatCompletionsText('Task finished')];
            });
          }
          const afterIndex = fixture.client.markEvents();
          const command = marker('RUN');
          const turn = reuse
            ? await fixture.client.runChat(scriptedOpenCodeRunRequest({
                chatId, command, permissionMode: explore ? 'acceptEdits' : 'default',
              }))
            : await fixture.client.startChat(scriptedOpenCodeStartRequest({
                chatId, command, projectPath: fixture.dirs.project,
                permissionMode: explore ? 'acceptEdits' : 'bypassPermissions',
              }));
          if (reuse && !explore) {
            const permissionOccurrenceId = await waitForToolPermissionRequest(fixture.client, chatId, afterIndex);
            await fixture.client.sendPermissionDecision({
              clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId, allow: true, alwaysAllow: false,
            });
          }
          await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex });
          expect(ids).toHaveLength(depth);
          if (explore) expect(await rejectionOf(access(target))).toMatchObject({ code: 'ENOENT' });
          model.assertSettled();
        }
      }, withScriptedOpenCode());
    }, 120_000);
  }

  for (const scenario of ['saved', 'one-off', 'restart'] as const) {
    test(`restores Default after Bypass (${scenario})`, async () => {
      const { model } = requireEnvironment();
      await withIntegrationFixture(`opencode-mode-${scenario}`, async (fixture) => {
        const chatId = fixture.newChatId();
        const denied = join(fixture.dirs.project, 'private.txt');
        const initial = marker('INITIAL');
        if (scenario === 'one-off') {
          await writeFile(denied, 'synthetic content');
          model.scriptTurn([chatCompletionsToolUse('call_fresh', 'read', { path: denied })]);
        }
        model.scriptTurn([chatCompletionsText(initial)]);
        const cursor = fixture.client.markEvents();
        const start = await fixture.client.startChat(scriptedOpenCodeStartRequest({
          chatId,
          projectPath: fixture.dirs.project,
          command: marker('START'),
          permissionMode: scenario === 'saved' ? 'bypassPermissions' : 'default',
        }));
        await waitForVisibleResponse({ fixture, chatId, turnId: start.turnId, marker: initial, afterIndex: cursor });
        if (scenario === 'one-off') {
          const page = await fixture.client.getMessages(chatId);
          const fresh = messagesOfType(page.messages, 'tool-result').find(row => row.toolId === 'call_fresh');
          expect(fresh?.isError).toBe(true);
        }
        const rounds = scenario === 'one-off' ? 2 : 1;
        for (let round = 0; round < rounds; round++) {
          if (scenario === 'saved') {
            const response = await fixture.client.fetch('/api/v1/chats/execution-settings', {
              method: 'PATCH',
              headers: { 'content-type': 'application/json' },
              body: JSON.stringify({ chatId, permissionMode: 'default' }),
            });
            expect(response.status).toBe(200);
          } else {
            const reply = marker('BYPASSED');
            model.scriptTurn([chatCompletionsToolUse(`call_bypass_${round}`, 'shell', {
              command: `printf bypass > bypass-${round}.txt`,
            })]);
            model.scriptTurn([chatCompletionsText(reply)]);
            const afterIndex = fixture.client.markEvents();
            const turn = await fixture.client.runChat(scriptedOpenCodeRunRequest({
              chatId, command: marker('BYPASS'), permissionMode: 'bypassPermissions',
            }));
            await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex });
            expect(await readMarker(fixture.dirs.project, `bypass-${round}.txt`)).toBe('bypass');
            if (scenario === 'restart') await fixture.restartGarcon();
          }
          model.scriptTurn([chatCompletionsToolUse(`call_default_${round}`, 'shell', {
            command: 'printf default > default.txt',
          })]);
          const done = marker('DONE');
          model.scriptTurn([chatCompletionsText(done)]);
          const afterIndex = fixture.client.markEvents();
          const request = scriptedOpenCodeRunRequest({ chatId, command: marker('DEFAULT') });
          delete request.permissionMode;
          const turn = await fixture.client.runChat(request);
          const permissionOccurrenceId = await waitForToolPermissionRequest(fixture.client, chatId, afterIndex);
          await fixture.client.sendPermissionDecision({
            clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId, allow: true, alwaysAllow: false,
          });
          await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: done, afterIndex });
          expect(await readMarker(fixture.dirs.project, 'default.txt')).toBe('default');
          const rules = readOpenCodeSessionPermission(await openCodeNativeSession(fixture, chatId));
          expect(rules?.some(rule => rule.action === 'browser')).toBe(false);
          if (scenario === 'one-off') {
            for (const [name, filePath] of [
              ['env', join(fixture.dirs.project, '.env')],
              ['outside', join(fixture.dirs.root, 'outside.txt')],
              ['denied', denied],
            ] as const) {
              await writeFile(filePath, 'synthetic content');
              const callId = `call_read_${round}_${name}`;
              model.scriptTurn([chatCompletionsToolUse(callId, 'read', { path: filePath })]);
              const answer = marker('READ');
              model.scriptTurn([chatCompletionsText(answer)]);
              const index = fixture.client.markEvents();
              const read = await fixture.client.runChat({
                ...request, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
                command: marker('READ_PROMPT'),
              });
              if (name !== 'denied') {
                const occurrence = await waitForToolPermissionRequest(fixture.client, chatId, index);
                await fixture.client.sendPermissionDecision({
                  clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId: occurrence,
                  allow: true, alwaysAllow: false,
                });
              }
              await waitForVisibleResponse({
                fixture, chatId, turnId: read.turnId, marker: answer, afterIndex: index,
              });
              const page = await fixture.client.getMessages(chatId);
              const result = messagesOfType(page.messages, 'tool-result').find(row => row.toolId === callId);
              expect(result?.isError).toBe(name === 'denied');
            }
          }
        }
        model.assertSettled();
      }, {
        ...withScriptedOpenCode(),
        async prepareWorkspace(dirs) {
          await requireEnvironment().prepareWorkspace(dirs);
          const { config } = openCodePaths(dirs);
          const data = await Bun.file(config).json();
          data.permissions = [{ action: 'read', resource: '*private.txt', effect: 'deny' }];
          await writeFile(config, JSON.stringify(data));
        },
      });
    }, 180_000);
  }

  test('[TLV5-PERM.02-OPENCODE-SCRIPTED-01] asks in default mode, resolves allow-once, executes the tool, and continues', async () => {
    const testEnvironment = requireEnvironment();
    const toolMarker = marker('ALLOWED_OUTPUT');
    const reply = marker('ALLOWED_REPLY');
    const command = `printf %s ${toolMarker} > allowed-marker.txt`;
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('call_allowed', 'shell', {
      command,
    })]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    const requestCursor = testEnvironment.model.markRequests();
    await withIntegrationFixture('opencode-permission-allow', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('ALLOWED_PROMPT'),
        permissionMode: 'default',
      }));

      const permissionOccurrenceId = await waitForToolPermissionRequest(
        fixture.client,
        chatId,
        cursor,
      );
      const pending = await fixture.client.getMessages(chatId);
      expectPendingPermission(pending, permissionOccurrenceId);
      const decision = await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
      });
      expect(decision.status).toBe('accepted');

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expect(await readMarker(fixture.dirs.project, 'allowed-marker.txt')).toBe(toolMarker);

      const transcript = await fixture.client.getMessages(chatId);
      expectPermissionTerminal(pending, transcript, permissionOccurrenceId, {
        type: 'permission-resolved', allowed: true,
      });
      const bash = messagesOfType(transcript.messages, 'bash-tool-use').find(
        (message) => message.command === command,
      );
      if (!bash) throw new Error('Allowed OpenCode shell tool use was not rendered.');
      const result = messagesOfType(transcript.messages, 'tool-result').find(
        (message) => message.toolId === bash.toolId,
      );
      expect(result?.isError).toBe(false);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-PERM.01-OPENCODE-SCRIPTED-01] allocates a fresh occurrence UUID for each permission on a resumed session', async () => {
    const { model } = requireEnvironment();
    await withIntegrationFixture('opencode-distinct-permission-occurrences', async (fixture) => {
      const chatId = fixture.newChatId();
      const occurrences: string[] = [];
      for (const phase of ['start', 'resume'] as const) {
        const output = marker(phase);
        const reply = `Reply for ${output}`;
        model.scriptTurn([chatCompletionsToolUse(`call_${phase}`, 'shell', {
          command: `printf %s ${output} > ${phase}.marker`,
        })]);
        model.scriptTurn([chatCompletionsText(reply)]);
        const input = { chatId, command: `Request ${output}`, permissionMode: 'default' as const };
        const cursor = fixture.client.markEvents();
        const turn = phase === 'start'
          ? await fixture.client.startChat(scriptedOpenCodeStartRequest({ ...input, projectPath: fixture.dirs.project }))
          : await fixture.client.runChat(scriptedOpenCodeRunRequest(input));
        const permissionOccurrenceId = await waitForToolPermissionRequest(fixture.client, chatId, cursor);
        expect(permissionOccurrenceId).toMatch(PERMISSION_OCCURRENCE_UUID);
        expect(occurrences).not.toContain(permissionOccurrenceId);
        occurrences.push(permissionOccurrenceId);
        expect((await fixture.client.sendPermissionDecision({
          clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId, allow: true, alwaysAllow: false,
        })).status).toBe('accepted');
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
        expect(await readMarker(fixture.dirs.project, `${phase}.marker`)).toBe(output);
      }
      const { messages } = await fixture.client.getMessages(chatId);
      expect(messagesOfType(messages, 'permission-request').map(({ permissionOccurrenceId }) => permissionOccurrenceId))
        .toEqual(occurrences);
      expect(messagesOfType(messages, 'permission-resolved').map(({ permissionOccurrenceId }) => permissionOccurrenceId))
        .toEqual(occurrences);
      const native = await openCodeNativeSession(fixture, chatId);
      expect(model.requests().map(({ sessionIdHeader }) => sessionIdHeader))
        .toEqual(Array(4).fill(native.agentSessionId));
      model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  async function steerBeforeDeclining(client: GarconTestClient, chatId: string, turnId: string) {
    const guidance = marker('DECLINE_GUIDANCE');
    expect(await client.steer({
      clientRequestId: crypto.randomUUID(),
      clientMessageId: crypto.randomUUID(),
      chatId,
      content: guidance,
    })).toMatchObject({ status: 'accepted', turnId });
    return guidance;
  }

  function expectSteeredReply(request: RecordedChatCompletionsRequest | undefined, guidance: string, feedback: string) {
    expect(request?.toolResults[0]?.content).toContain(feedback);
    expect(request?.userTexts.filter(text => text === guidance)).toHaveLength(1);
    const messages = JSON.stringify(request?.body.messages);
    expect(messages.indexOf(guidance)).toBeGreaterThan(messages.indexOf(feedback));
  }

  test('[TLV5-PERM.02-OPENCODE-SCRIPTED-02] resolves rejection without executing the command or wedging the chat', () => denyTool(false), 120_000);
  test('delivers the waiting steer after Deny', () => denyTool(true), 120_000);

  async function denyTool(steer: boolean) {
    const testEnvironment = requireEnvironment();
    const reply = marker('REJECTED_REPLY');
    const command = `printf %s nope > rejected-marker.txt`;
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('call_rejected', 'shell', {
      command,
    })]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    const requestCursor = testEnvironment.model.markRequests();
    await withIntegrationFixture('opencode-permission-reject', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('REJECTED_PROMPT'),
        permissionMode: 'default',
      }));

      const permissionOccurrenceId = await waitForToolPermissionRequest(
        fixture.client,
        chatId,
        cursor,
      );
      const pending = await fixture.client.getMessages(chatId);
      expectPendingPermission(pending, permissionOccurrenceId);
      const guidance = steer ? await steerBeforeDeclining(fixture.client, chatId, turn.turnId) : undefined;
      expect(await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
      })).toMatchObject({ status: 'accepted' });

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expect(await rejectionOf(access(join(fixture.dirs.project, 'rejected-marker.txt')))).toMatchObject({ code: 'ENOENT' });

      const transcript = await fixture.client.getMessages(chatId);
      expectPermissionTerminal(pending, transcript, permissionOccurrenceId, {
        type: 'permission-resolved', allowed: false,
      });
      const rejectedTool = messagesOfType(transcript.messages, 'bash-tool-use').find(
        (message) => message.command === command,
      );
      if (!rejectedTool) throw new Error('Rejected OpenCode shell tool use was not rendered.');
      const rejectedResult = messagesOfType(transcript.messages, 'tool-result').find(
        (message) => message.toolId === rejectedTool.toolId,
      );
      expect(rejectedResult?.isError).toBe(true);
      expect(messagesOfType(transcript.messages, 'error')).toEqual([]);
      const requests = testEnvironment.model.requestsSince(requestCursor);
      expect(requests).toHaveLength(2);
      if (guidance) expectSteeredReply(requests[1], guidance, 'User denied tool use');
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }

  test('answers the question tool through the permission channel in bypass mode', async () => {
    const testEnvironment = requireEnvironment();
    const reply = 'SCRIPTED_OPENCODE_QUESTION_ANSWERED_REPLY';
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_question_answered',
      'question',
      {
        questions: [
          {
            header: 'Mode',
            question: 'Which mode?',
            options: [
              { label: 'Fast', description: 'Complete quickly.' },
              { label: 'Careful', description: 'Check boundaries.' },
            ],
          },
          {
            header: 'Checks',
            question: 'Which checks?',
            multiple: true,
            options: [
              { label: 'Unit', description: 'Run unit tests.' },
              { label: 'Integration', description: 'Run integration tests.' },
            ],
          },
        ],
      },
    )]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    const requestCursor = testEnvironment.model.markRequests();
    await withIntegrationFixture('opencode-question-answer', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_QUESTION_ANSWERED_PROMPT',
        permissionMode: 'bypassPermissions',
      }));

      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        () => true,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (
        permission.message.type !== 'permission-request'
        || permission.message.requestedTool.type !== 'ask-user-question-tool-use'
      ) {
        throw new Error('OpenCode question permission request was not found.');
      }
      expect(permission.message.permissionOccurrenceId).toMatch(PERMISSION_OCCURRENCE_UUID);
      expect(permission.message.permissionOccurrenceId).not.toBe('call_question_answered');
      expect(permission.message.requestedTool.questions).toEqual([
        {
          id: 'question-1',
          prompt: 'Which mode?',
          header: 'Mode',
          options: [
            {
              id: 'question-1-option-1',
              label: 'Fast',
              description: 'Complete quickly.',
            },
            {
              id: 'question-1-option-2',
              label: 'Careful',
              description: 'Check boundaries.',
            },
          ],
          allowMultiple: false,
        },
        {
          id: 'question-2',
          prompt: 'Which checks?',
          header: 'Checks',
          options: [
            {
              id: 'question-2-option-1',
              label: 'Unit',
              description: 'Run unit tests.',
            },
            {
              id: 'question-2-option-2',
              label: 'Integration',
              description: 'Run integration tests.',
            },
          ],
          allowMultiple: true,
        },
      ]);

      const decision = await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
        response: {
          type: 'ask-user-question-response',
          outcome: 'answered',
          answers: [
            { questionId: 'question-1', selectedOptionIds: ['question-1-option-2'] },
            {
              questionId: 'question-2',
              selectedOptionIds: ['question-2-option-1', 'question-2-option-2'],
            },
          ],
        },
      });
      expect(decision.status).toBe('accepted');

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      const requests = testEnvironment.model.requestsSince(requestCursor);
      expect(requests).toHaveLength(2);
      expect(requests[1]?.toolResults).toEqual([{
        toolCallId: 'call_question_answered',
        content: expect.stringContaining('"Which mode?"="Careful"'),
      }]);

      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'ask-user-question-tool-use')).toHaveLength(1);
      expect(messagesOfType(transcript.messages, 'unknown-tool-use')).toEqual([]);
      expect(messagesOfType(transcript.messages, 'permission-resolved')).toEqual([
        expect.objectContaining({
          permissionOccurrenceId: permission.message.permissionOccurrenceId,
          allowed: true,
        }),
      ]);

      await reloadFromNativeHistory(fixture, chatId);
      const reloaded = await fixture.client.getMessages(chatId);
      expect(reloaded.transcriptViewId).not.toBe(transcript.transcriptViewId);
      expect(messagesOfType(reloaded.messages, 'ask-user-question-tool-use')).toHaveLength(1);
      expect(messagesOfType(reloaded.messages, 'unknown-tool-use')).toEqual([]);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-PERM.02-OPENCODE-SCRIPTED-03] [TLV5-PERM.07-OPENCODE-SCRIPTED-01] cancels a pending question once on interrupt and leaves the next turn clean', async () => {
    const testEnvironment = requireEnvironment();
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_question_interrupted',
      'question',
      {
        questions: [{
          header: 'Interrupt',
          question: 'Continue this turn?',
          options: [{ label: 'Continue', description: 'Continue the active turn.' }],
        }],
      },
    )]);

    await withIntegrationFixture('opencode-question-interrupt', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_QUESTION_INTERRUPT_PROMPT',
        permissionMode: 'bypassPermissions',
      }));
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        (row) => row.message.type === 'permission-request'
          && row.message.requestedTool.type === 'ask-user-question-tool-use',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') {
        throw new Error('Interrupted OpenCode question request was not found.');
      }
      const permissionOccurrenceId = permission.message.permissionOccurrenceId;
      const pending = await fixture.client.getMessages(chatId);
      expectPendingPermission(pending, permissionOccurrenceId);
      const beforeStop = await fixture.client.getChatSnapshot(chatId, 0);
      expect(beforeStop.transientFeed.rows).toContainEqual(permission);
      const staleControl = {
        serverInstanceId: beforeStop.transientFeed.serverInstanceId,
        chatId,
        runId: permission.runId,
        permissionOccurrenceId,
      };
      const native = await openCodeNativeSession(fixture, chatId);

      const stopCursor = fixture.client.markEvents();
      expect(await fixture.client.stopChat({
        clientRequestId: crypto.randomUUID(),
        chatId,
      })).toMatchObject({ outcome: 'interrupt-requested' });
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: stopCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      await fixture.client.waitForSessionStopped(chatId, {
        afterIndex: stopCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages'
          && event.chatId === chatId
          && event.messages.some((entry) => entry.message.type === 'permission-cancelled'
            && entry.message.permissionOccurrenceId
              === permissionOccurrenceId),
        'OpenCode question cancellation',
        { afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );

      const stopped = await fixture.client.getMessages(chatId);
      expectPermissionTerminal(pending, stopped, permissionOccurrenceId, { type: 'permission-cancelled' });
      const afterStop = await fixture.client.getChatSnapshot(chatId, 0);
      expect(afterStop.transientFeed.serverInstanceId).toBe(staleControl.serverInstanceId);
      expect(afterStop.transientFeed.rows.some(row => row.permissionOccurrenceId === permissionOccurrenceId)).toBe(false);
      expect(await rejectionOf(fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
        control: staleControl,
        response: {
          type: 'ask-user-question-response',
          outcome: 'skipped',
          reason: 'Stopped question',
        },
      }))).toMatchObject({
        status: 409,
        body: { errorCode: 'PERMISSION_NOT_ACTIONABLE', retryable: false },
      });

      testEnvironment.model.reset();
      const recoveryReply = 'SCRIPTED_OPENCODE_QUESTION_INTERRUPT_RECOVERY_REPLY';
      testEnvironment.model.scriptTurn([chatCompletionsText(recoveryReply)]);
      const recoveryCursor = fixture.client.markEvents();
      const recovery = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId,
        command: 'SCRIPTED_OPENCODE_QUESTION_INTERRUPT_RECOVERY_PROMPT',
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: recovery.turnId,
        marker: recoveryReply,
        afterIndex: recoveryCursor,
      });

      const recovered = await fixture.client.getMessages(chatId);
      expect(recovered.transcriptViewId).toBe(stopped.transcriptViewId);
      expect(permissionLifecycle(recovered)).toEqual(permissionLifecycle(stopped));
      expect(messagesOfType(recovered.messages, 'unknown-tool-use')).toEqual([]);
      expect(testEnvironment.model.requests().map(({ sessionIdHeader, lastUserText }) => ({
        sessionIdHeader, lastUserText,
      }))).toEqual([
        { sessionIdHeader: native.agentSessionId, lastUserText: 'SCRIPTED_OPENCODE_QUESTION_INTERRUPT_PROMPT' },
        { sessionIdHeader: native.agentSessionId, lastUserText: 'SCRIPTED_OPENCODE_QUESTION_INTERRUPT_RECOVERY_PROMPT' },
      ]);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('delivers steering accepted during a pending question exactly once', async () => {
    const testEnvironment = requireEnvironment();
    const reply = 'SCRIPTED_OPENCODE_QUESTION_STEER_REPLY';
    const steering = 'SCRIPTED_OPENCODE_QUESTION_STEER_GUIDANCE';
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_question_steered',
      'question',
      {
        questions: [{
          header: 'Mode',
          question: 'Which mode?',
          options: [{ label: 'Careful', description: 'Check each boundary.' }],
        }],
      },
    )]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);
    const requestCursor = testEnvironment.model.markRequests();

    await withIntegrationFixture('opencode-question-steer', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_QUESTION_STEER_PROMPT',
        permissionMode: 'bypassPermissions',
      }));
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        (row) => row.message.type === 'permission-request'
          && row.message.requestedTool.type === 'ask-user-question-tool-use',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') {
        throw new Error('Steered OpenCode question request was not found.');
      }

      expect(await fixture.client.steer({
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        chatId,
        content: steering,
      })).toMatchObject({ status: 'accepted', turnId: turn.turnId });
      expect(await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
        response: {
          type: 'ask-user-question-response',
          outcome: 'answered',
          answers: [{
            questionId: 'question-1',
            selectedOptionIds: ['question-1-option-1'],
          }],
        },
      })).toMatchObject({ status: 'accepted' });

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      const requests = testEnvironment.model.requestsSince(requestCursor);
      expect(requests).toHaveLength(2);
      expect(requests[1]?.userTexts.filter((text) => text === steering)).toHaveLength(1);
      expect(messagesOfType(
        (await fixture.client.getMessages(chatId)).messages,
        'permission-resolved',
      )).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('keeps a pending question inert after restart and rejects its stale control', async () => {
    const testEnvironment = requireEnvironment();
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_question_stale',
      'question',
      {
        questions: [{
          header: 'Restart',
          question: 'Keep this request active?',
          options: [{ label: 'No', description: 'Leave the old request inert.' }],
        }],
      },
    )]);

    await withIntegrationFixture('opencode-question-restart', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_QUESTION_RESTART_PROMPT',
        permissionMode: 'bypassPermissions',
      }));
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        (row) => row.message.type === 'permission-request'
          && row.message.requestedTool.type === 'ask-user-question-tool-use',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') {
        throw new Error('Restarted OpenCode question request was not found.');
      }
      const beforeRestart = await fixture.client.getChatSnapshot(chatId, 0);
      const staleControl = {
        serverInstanceId: beforeRestart.transientFeed.serverInstanceId,
        chatId,
        runId: permission.runId,
        permissionOccurrenceId: permission.permissionOccurrenceId,
      };

      await fixture.restartGarcon();

      const restarted = await fixture.client.getChatSnapshot(chatId, 0);
      expect(restarted.transientFeed.serverInstanceId).not.toBe(staleControl.serverInstanceId);
      expect(restarted.transientFeed.rows).toEqual([]);
      const transcript = await fixture.client.getMessages(chatId);
      const durableRequests = messagesOfType(transcript.messages, 'permission-request');
      expect(durableRequests).toEqual([
        expect.objectContaining({
          permissionOccurrenceId: permission.message.permissionOccurrenceId,
        }),
      ]);
      expect(durableRequests[0]?.requestedTool.type).toBe('ask-user-question-tool-use');
      expect(messagesOfType(transcript.messages, 'permission-resolved')).toEqual([]);

      expect(await rejectionOf(fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
        control: staleControl,
        response: {
          type: 'ask-user-question-response',
          outcome: 'skipped',
          reason: 'The server restarted',
        },
      }))).toMatchObject({
        status: 409,
        body: {
          errorCode: 'PERMISSION_NOT_ACTIONABLE',
          retryable: false,
        },
      });
      expect(messagesOfType(
        (await fixture.client.getMessages(chatId)).messages,
        'permission-resolved',
      )).toEqual([]);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('rejects Skip without letting manual bypass hide the question', () => skipQuestion(false), 120_000);
  test('delivers the waiting steer after Skip', () => skipQuestion(true), 120_000);

  async function skipQuestion(steer: boolean) {
    const testEnvironment = requireEnvironment();
    const reply = 'SCRIPTED_OPENCODE_QUESTION_SKIPPED_REPLY';
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_question_skipped',
      'question',
      {
        questions: [{
          header: 'Continue',
          question: 'Continue?',
          options: [{ label: 'Yes', description: 'Continue.' }],
        }],
      },
    )]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    const requestCursor = testEnvironment.model.markRequests();
    await withIntegrationFixture('opencode-question-skip', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_QUESTION_SKIPPED_PROMPT',
        permissionMode: 'manualBypass',
      }));

      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        () => true,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (
        permission.message.type !== 'permission-request'
        || permission.message.requestedTool.type !== 'ask-user-question-tool-use'
      ) {
        throw new Error('OpenCode question permission request was not found.');
      }
      const guidance = steer ? await steerBeforeDeclining(fixture.client, chatId, turn.turnId) : undefined;
      await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
        response: {
          type: 'ask-user-question-response',
          outcome: 'skipped',
          reason: 'User skipped question',
        },
      });

      if (steer) {
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      } else {
        const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
          afterIndex: cursor,
          timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });
        expect(terminal.type).toBe('agent-run-failed');
        expect(terminal).toMatchObject({ error: 'OpenCode interrupted the turn' });

        const recoveryCursor = fixture.client.markEvents();
        const recovery = await fixture.client.runChat(scriptedOpenCodeRunRequest({
          chatId,
          command: 'SCRIPTED_OPENCODE_QUESTION_SKIPPED_RECOVERY_PROMPT',
          permissionMode: 'manualBypass',
        }));
        await waitForVisibleResponse({
          fixture,
          chatId,
          turnId: recovery.turnId,
          marker: reply,
          afterIndex: recoveryCursor,
        });
      }
      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'ask-user-question-tool-use')).toHaveLength(1);
      expect(messagesOfType(transcript.messages, 'unknown-tool-use')).toEqual([]);
      expect(messagesOfType(transcript.messages, 'permission-resolved')).toEqual([
        expect.objectContaining({
          permissionOccurrenceId: permission.message.permissionOccurrenceId,
          allowed: false,
        }),
      ]);
      const requests = testEnvironment.model.requestsSince(requestCursor);
      expect(requests).toHaveLength(2);
      if (guidance) expectSteeredReply(requests[1], guidance, 'The user skipped this question and sent a message instead.');
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }

  test('rejects an empty question request instead of leaving the turn blocked', async () => {
    const testEnvironment = requireEnvironment();
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_question_empty',
      'question',
      { questions: [] },
    )]);
    testEnvironment.model.scriptTurn([chatCompletionsText('Empty question rejected')]);
    const requestCursor = testEnvironment.model.markRequests();

    await withIntegrationFixture('opencode-question-empty', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_EMPTY_QUESTION_PROMPT',
        permissionMode: 'bypassPermissions',
      }));

      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(terminal.type).toBe('agent-run-finished');
      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'permission-request')).toEqual([]);
      const requests = testEnvironment.model.requestsSince(requestCursor);
      expect(requests).toHaveLength(2);
      expect(requests[1]?.toolResults[0]?.toolCallId).toBe('call_question_empty');
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('rejects a partially unrenderable question request instead of shifting answers', async () => {
    const testEnvironment = requireEnvironment();
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_question_gap',
      'question',
      {
        questions: [
          {
            header: 'Hidden',
            question: '',
            options: [{ label: 'Wrong answer', description: 'Must not receive a later answer.' }],
          },
          {
            header: 'Visible',
            question: 'SCRIPTED_OPENCODE_PERMISSION_QUESTION_GAP_VISIBLE',
            options: [
              { label: 'Yes', description: 'Choose yes.' },
              { label: 'No', description: 'Choose no.' },
            ],
          },
        ],
      },
    )]);
    const requestCursor = testEnvironment.model.markRequests();

    await withIntegrationFixture('opencode-question-gap', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'SCRIPTED_OPENCODE_PERMISSION_QUESTION_GAP_PROMPT',
        permissionMode: 'bypassPermissions',
      }));

      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(terminal.type).toBe('agent-run-failed');
      expect(terminal).toMatchObject({ error: 'OpenCode interrupted the turn' });
      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'permission-request')).toEqual([]);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  for (const depth of [1, 2]) {
    test(`routes a child doom_loop request at depth ${depth} through the captured ancestor`, async () => {
      environment?.dispose();
      environment = startScriptedOpenCodeTestEnvironment({ nestedTaskAgent: true, subagentDepth: depth });
      const { model } = environment;
      const finalReply = marker('PARENT_REPLY');
      const childReply = marker('CHILD_REPLY');
      const grandchildReply = marker('GRANDCHILD_REPLY');
      const delegate = (id: string) => chatCompletionsToolUse(id, 'subagent', {
        agent: 'scripted-nested',
        description: 'Exercise child permissions',
        prompt: 'Exercise the fixture blocker and return the requested marker.',
      });
      model.scriptTurn([delegate('call_parent_task')]);
      let child: string | null = null;
      for (let i = 0; i < 4 * depth; i++) {
        model.scriptTurn((request) => {
          const report = request.lastUserText?.includes('<background-result');
          if (!request.parentSessionIdHeader) {
            return [chatCompletionsText(request.lastUserText?.includes(childReply) ? finalReply : 'Waiting for child')];
          }
          child ??= request.sessionIdHeader;
          if (depth === 2 && child === request.sessionIdHeader) {
            if (!request.toolResults.length) return [delegate('call_child_task')];
            return [chatCompletionsText(report ? childReply : 'Waiting for grandchild')];
          }
          if (!request.toolResults.length) return [chatCompletionsToolUse('call_blocker', 'ask_ancestor', {})];
          return [chatCompletionsText(depth === 1 ? childReply : grandchildReply)];
        });
      }

      await withIntegrationFixture(`opencode-task-permission-${depth}`, async (fixture) => {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
          chatId,
          projectPath: fixture.dirs.project,
          command: marker('TASK_PROMPT'),
          permissionMode: 'default',
        }));
        const permission = await fixture.client.waitForTransientPermission(
          chatId,
          (row) => row.message.type === 'permission-request'
            && row.message.requestedTool.type === 'request-permissions-tool-use'
            && row.message.requestedTool.reason === 'DoomLoop',
          { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
        );
        if (permission.message.type !== 'permission-request') throw new Error('Missing child approval');
        const { permissionOccurrenceId } = permission.message;
        expect(await fixture.client.sendPermissionDecision({
          clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId, allow: true, alwaysAllow: false,
        })).toMatchObject({ status: 'accepted' });
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: finalReply, afterIndex: cursor });

        const { messages } = await fixture.client.getMessages(chatId);
        expect(messagesOfType(messages, 'task-tool-use')).toHaveLength(1);
        expect(messagesOfType(messages, 'permission-resolved')).toEqual([
          expect.objectContaining({ permissionOccurrenceId, allowed: true }),
        ]);
        expect(JSON.stringify(messages)).not.toContain(childReply);
        expect(JSON.stringify(messages)).not.toContain(grandchildReply);
        const requests = model.requests();
        expect(requests).toHaveLength(4 * depth + 1);
        expect(requests.at(-1)?.lastUserText).toContain(childReply);
        expect(requests.flatMap((r) => r.toolResults).find((r) => r.toolCallId === 'call_blocker'))
          .toMatchObject({ content: '{"blocker":"allowed"}' });
        model.assertSettled();
      }, withApprovalTools(environment, { ask_ancestor: ['blocker'] }, [], 'doom_loop'));
    }, 120_000);
  }

  test('honors a pending automatic reply when leaving Manual Bypass', async () => {
    environment?.dispose();
    environment = startScriptedOpenCodeTestEnvironment({ proxy: true });
    const { model } = environment;
    const reply = marker('AFTER_APPROVAL');
    const held = model.scriptHeldTurn([chatCompletionsToolUse('call_pending', 'shell', {
      command: 'touch approved.txt',
    })]);
    model.scriptTurn([chatCompletionsText(reply)]);
    await withIntegrationFixture('opencode-pending-automatic', async fixture => {
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: marker('START'), permissionMode: 'manualBypass',
      }));
      await held.requested;
      const transport = OpenCodeTransportController.forFixture(fixture);
      const { agentSessionId } = await openCodeNativeSession(fixture, chatId);
      const prefix = `/session/${agentSessionId}/permission/`;
      await transport.stallNextPost(prefix);
      held.release();
      await transport.waitForRequest('POST', prefix);
      const change = await fixture.client.fetch('/api/v1/chats/execution-settings', {
        method: 'PATCH', headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ chatId, permissionMode: 'default' }),
      });
      expect(change.ok).toBe(true);
      const path = join(fixture.dirs.project, 'approved.txt');
      expect(await rejectionOf(access(path))).toMatchObject({ code: 'ENOENT' });
      const permissions = async () => messagesOfType((await fixture.client.getMessages(chatId)).messages, 'permission-request');
      expect(await permissions()).toEqual([]);
      await transport.releasePost();
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex });
      await access(path);
      expect(await permissions()).toEqual([]);
      model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('auto-replies once in manualBypass without emitting a user permission row', async () => {
    const testEnvironment = requireEnvironment();
    const toolMarker = marker('MANUAL_BYPASS_OUTPUT');
    const reply = marker('MANUAL_BYPASS_REPLY');
    const command = `printf %s ${toolMarker} > manual-bypass-marker.txt`;
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('call_manual_bypass', 'shell', {
      command,
    })]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    const requestCursor = testEnvironment.model.markRequests();
    await withIntegrationFixture('opencode-permission-manual-bypass', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('MANUAL_BYPASS_PROMPT'),
        permissionMode: 'manualBypass',
      }));

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expect(await readMarker(fixture.dirs.project, 'manual-bypass-marker.txt'))
        .toBe(toolMarker);

      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'permission-request')).toEqual([]);
      expect(messagesOfType(transcript.messages, 'permission-resolved')).toEqual([]);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('emits no permission request in bypassPermissions mode', async () => {
    const testEnvironment = requireEnvironment();
    const toolMarker = marker('BYPASS_OUTPUT');
    const reply = marker('BYPASS_REPLY');
    const command = `printf %s ${toolMarker} > bypass-marker.txt`;
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('call_bypass', 'shell', {
      command,
    })]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    const requestCursor = testEnvironment.model.markRequests();
    await withIntegrationFixture('opencode-permission-bypass', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('BYPASS_PROMPT'),
        permissionMode: 'bypassPermissions',
      }));

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expect(await readMarker(fixture.dirs.project, 'bypass-marker.txt')).toBe(toolMarker);

      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'permission-request')).toEqual([]);
      expect(fixture.client.eventsSince(cursor).some((event) =>
        event.type === 'chat-messages'
        && event.chatId === chatId
        && event.messages.some((entry) => entry.message.type === 'permission-request')
      )).toBe(false);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);
});

function permissionLifecycle(page: ChatMessagesPage) {
  return page.messages.filter(({ message }) =>
    message.type === 'permission-request' || message.type === 'permission-resolved'
    || message.type === 'permission-cancelled' || message.type === 'permission-expired');
}

function expectPendingPermission(page: ChatMessagesPage, permissionOccurrenceId: string): void {
  expect(permissionLifecycle(page)).toEqual([
    expect.objectContaining({
      ordinal: expect.any(Number),
      message: expect.objectContaining({ type: 'permission-request', permissionOccurrenceId }),
    }),
  ]);
}

function expectPermissionTerminal(
  pending: ChatMessagesPage,
  settled: ChatMessagesPage,
  permissionOccurrenceId: string,
  terminal: { type: 'permission-resolved'; allowed: boolean } | { type: 'permission-cancelled' },
): void {
  const [request] = permissionLifecycle(pending);
  if (!request) throw new Error('Missing the original durable permission request.');
  const lifecycle = permissionLifecycle(settled);
  expect(settled.chatId).toBe(pending.chatId);
  expect(settled.transcriptViewId).toBe(pending.transcriptViewId);
  expect(lifecycle).toEqual([
    request,
    expect.objectContaining({
      ordinal: expect.any(Number),
      message: expect.objectContaining({ ...terminal, permissionOccurrenceId }),
    }),
  ]);
  expect(lifecycle[1]!.ordinal).toBeGreaterThan(request.ordinal);
}

async function waitForToolPermissionRequest(
  client: GarconTestClient,
  chatId: string,
  cursor: number,
): Promise<string> {
  const permission = await client.waitForTransientPermission(
    chatId,
    () => true,
    { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
  );
  if (permission.message.type !== 'permission-request') {
    throw new Error('OpenCode tool permission request was not found.');
  }
  expect(permission.message.requestedTool.type).toBe('request-permissions-tool-use');
  return permission.message.permissionOccurrenceId;
}

async function readMarker(projectDir: string, name: string): Promise<string> {
  return readFile(join(projectDir, name), 'utf8');
}

function requireEnvironment(): ScriptedOpenCodeTestEnvironment {
  if (!environment) throw new Error('Scripted OpenCode environment was not initialized.');
  return environment;
}

function withScriptedOpenCode(): IntegrationFixtureOptions {
  return requireEnvironment();
}

function marker(label: string): string {
  return `SCRIPTED_OPENCODE_PERMISSION_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}
