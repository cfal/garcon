import { mkdir, readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { Database } from 'bun:sqlite';
import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { chatCompletionsText, chatCompletionsToolUse } from '../../support/fake-chat-completions-model.js';
import { initializeFixtureRepository, runFixtureGit } from '../../support/git-fixture.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { waitForVisibleResponse } from '../../support/live-agent.js';
import {
  openCodeNativeSession, readOpenCodeSessionCount, readOpenCodeSessionRows,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';

let environment: ScriptedOpenCodeTestEnvironment;

describe.skipIf(process.platform !== 'linux')('OpenCode tool policy', () => {
  beforeEach(() => {
    environment = startScriptedOpenCodeTestEnvironment({ nestedTaskAgent: true });
  });
  afterEach(() => environment.dispose());

  for (const flags of ['default', 'all']) {
    test(`classifies every Bypass tool directly and inside execute with ${flags} flags`, async () => {
      const { model } = environment;
      const cursor = model.markRequests();
      const code = `
        function names(group, prefix = '') {
          return Object.keys(group).flatMap(key => Object.keys(group[key]).length
            ? names(group[key], prefix + key + '.') : [prefix + key])
        }
        return names(tools).sort().join(',')
      `;
      model.scriptTurn([chatCompletionsToolUse('inventory', 'execute', { code })]);
      model.scriptTurn([chatCompletionsText('Inventory complete')]);
      await withIntegrationFixture('opencode-tool-inventory', async fixture => {
        const chatId = fixture.newChatId();
        const afterIndex = fixture.client.markEvents();
        const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
          chatId, projectPath: fixture.dirs.project, command: 'Inventory', permissionMode: 'bypassPermissions',
        }));
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, afterIndex });
        const [first, second] = model.requestsSince(cursor);
        const direct = first.body.tools as Array<{ function: { name: string } }>;
        const directPolicy = {
          checksPermission: flags === 'all'
            ? ['question', 'skill', 'subagent']
            : ['edit', 'glob', 'grep', 'question', 'read', 'shell', 'skill', 'subagent', 'webfetch', 'websearch', 'write'],
          onlyOwnBackgroundJobs: flags === 'all' ? ['cancel'] : [],
          checksNestedTools: ['execute'],
        };
        const codePolicy = {
          checksPermission: ['browser', 'opencode.list_mcp_events', 'opencode.list_mcp_resources',
            'opencode.read_mcp_resource', 'opencode.worktree_remove'],
          readOnly: ['opencode.models', 'opencode.worktree_list'],
          bypassOnly: [
            'automation.create', 'automation.delete', 'automation.list', 'automation.pause',
            'automation.resume', 'automation.update', 'opencode.session.create', 'opencode.session.interrupt',
            'opencode.session.prompt', 'opencode.session.rename', 'opencode.worktree_create',
          ],
        };
        if (flags === 'all') {
          codePolicy.checksPermission.push('cd', 'edit', 'machine.copy', 'machine.forward', 'machine.move',
            'opencode.artifact_create', 'opencode.artifact_update', 'read', 'shell', 'websearch', 'write');
          codePolicy.readOnly.push('machine.list', 'opencode.artifact_read');
          codePolicy.bypassOnly.push('machine.unforward', 'opencode.artifact_delete',
            'opencode.session.read', 'opencode.session.search');
        }
        expect(second.toolResults[0].content.split(',')).toEqual(Object.values(codePolicy).flat().sort());
        expect(direct.map(tool => tool.function.name).sort()).toEqual(Object.values(directPolicy).flat().sort());
        model.assertSettled();
      }, { ...environment, serverEnvironment: flags === 'all' ? { OPENCODE_FLAGS: 'all' } : {} });
    }, 120_000);
  }

  for (const permissionMode of ['default', 'acceptEdits'] as const) {
    test(`${permissionMode} keeps parent and child tools inside their session`, async () => {
      const { model } = environment;
      await withIntegrationFixture(`opencode-tools-${permissionMode}`, async fixture => {
        const projectPath = fixture.dirs.project;
        await initializeFixtureRepository(projectPath);
        const outside = join(fixture.dirs.root, 'outside');
        await mkdir(outside);
        const worktrees = () => runFixtureGit(projectPath, 'worktree', 'list', '--porcelain');
        const before = await worktrees();
        const held = model.scriptHeldTurn([chatCompletionsText('Original reply')]);
        const target = fixture.newChatId();
        const afterIndex = fixture.client.markEvents();
        const original = await fixture.client.startChat(scriptedOpenCodeStartRequest({
          chatId: target, projectPath, command: 'Original prompt', permissionMode: 'bypassPermissions',
        }));
        try {
          await held.requested;
          const native = await openCodeNativeSession(fixture, target);
          const sessionID = native.agentSessionId;
          const count = readOpenCodeSessionCount(native.databasePath);
          const calls = [
            ['opencode.session.create', { directory: outside, prompt: 'Outside prompt' }],
            ['opencode.session.prompt', { sessionID, text: 'Other prompt' }],
            ['opencode.session.interrupt', { sessionID }],
            ['opencode.worktree_create', { name: 'synthetic' }],
            ['automation.create', { name: 'Synthetic', trigger: { type: 'at', at: 'in 1 hour' },
              action: { type: 'prompt', prompt: 'Scheduled prompt', to: { session: sessionID } } }],
          ] as const;
          const code = `
            const blocked = []
            for (const [path, input] of ${JSON.stringify(calls)}) {
              let offered = false
              try {
                const tool = path.split('.').reduce((value, key) => value[key], tools)
                offered = true
                await tool(input)
              } catch (error) {
                if (!offered || String(error).includes('Unknown tool')) blocked.push(path)
              }
            }
            return blocked.join(',')
          `;
          const cursor = model.markRequests();
          model.scriptTurn([chatCompletionsToolUse('parent_check', 'execute', { code })]);
          model.scriptTurn([chatCompletionsToolUse('delegate', 'subagent', {
            agent: 'scripted-nested', description: 'Check child permissions', prompt: 'Check tools',
          })]);
          let attempted = false;
          for (let i = 0; i < 4; i++) {
            model.scriptTurn(request => {
              if (!request.parentSessionIdHeader) {
                return [chatCompletionsText(request.lastUserText?.includes('<background-result') ? 'Finished checks' : 'Waiting')];
              }
              if (attempted) return [chatCompletionsText('Child finished')];
              attempted = true;
              return [chatCompletionsToolUse('child_check', 'execute', { code })];
            });
          }
          const chatId = fixture.newChatId();
          const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
            chatId, projectPath, command: 'Check tools', permissionMode,
          }));
          await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, afterIndex, marker: 'Finished checks' });
          const requests = model.requestsSince(cursor);
          for (const child of [false, true]) {
            const outputs = requests.filter(r => Boolean(r.parentSessionIdHeader) === child).flatMap(r => r.toolResults);
            expect(outputs.some(result => result.content.includes(calls.map(([path]) => path).join(',')))).toBe(true);
          }
          expect(readOpenCodeSessionCount(native.databasePath)).toBe(count + 2);
          expect(readOpenCodeSessionRows(native).messages.filter(row => row.data.type === 'user')).toHaveLength(1);
          expect(await worktrees()).toBe(before);
          const db = new Database(native.databasePath, { readonly: true });
          try {
            expect(db.query('SELECT id FROM automation').all()).toEqual([]);
          } finally {
            db.close();
          }
        } finally {
          held.release();
        }
        await waitForVisibleResponse({ fixture, chatId: target, turnId: original.turnId, afterIndex, marker: 'Original reply' });
        model.assertSettled();
      }, environment);
    }, 120_000);
  }

  test('Accept Edits asks before forced removal outside the project and writes inside it freely', async () => {
    const { model } = environment;
    await withIntegrationFixture('opencode-worktree-remove', async fixture => {
      const projectPath = fixture.dirs.project;
      const sibling = join(fixture.dirs.root, 'sibling');
      await initializeFixtureRepository(projectPath);
      await runFixtureGit(projectPath, 'worktree', 'add', '-b', 'sibling', sibling);
      const path = join(projectPath, 'inside.txt');
      model.scriptTurn([chatCompletionsToolUse('inside', 'write', { path, content: 'Local edit' })]);
      model.scriptTurn([chatCompletionsToolUse('remove', 'execute', {
        code: `return await tools.opencode.worktree_remove(${JSON.stringify({ directory: sibling, force: true })})`,
      })]);
      model.scriptTurn([chatCompletionsText('Done')]);
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath, command: 'Edit and remove', permissionMode: 'acceptEdits',
      }));
      const event = await fixture.client.waitForTransientPermission(chatId, () => true, { afterIndex, timeoutMs: 15_000 });
      if (event.message.type !== 'permission-request') throw new Error('Missing removal question');
      expect(await readFile(path, 'utf8')).toContain('Local edit');
      expect(JSON.stringify(event.message)).toContain(sibling);
      await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId: event.message.permissionOccurrenceId,
        allow: false, alwaysAllow: false,
      });
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, afterIndex });
      expect(await runFixtureGit(projectPath, 'worktree', 'list', '--porcelain')).toContain(sibling);
      model.assertSettled();
    }, environment);
  }, 120_000);
});
