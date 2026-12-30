import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import type { ChatSearchResponse } from '../../../contract/chat-search.js';
import { effectiveExecutorId } from '../../../contract/executors.js';
import { cliConfigDir, withCliFixture, runCli, setExecutorCliPolicy } from '../../support/cli-fixture.js';
import type { WorkspaceScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { remoteBackendsForTrace } from '../../support/execution-backend.js';
import { GarconTestClient } from '../../support/garcon-client.js';
import { workspacePolicyRequest } from '../../support/garcon-script.js';
import { invokeCliProbe } from '../../support/ipc-cli-probe.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';

for (const executionBackend of remoteBackendsForTrace()) {
  test(`CLI targets catalogs, starts and native lookups independently of its origin (${executionBackend})`, async () => {
    await withCliFixture(`executor-cli-targets-${executionBackend}`, async fixture => {
      const remoteId = fixture.client.executorId;
      const agent = fixture.directAgents.openAi;
      const projectPath = join(fixture.dirs.project, 'synthetic-project ');
      await mkdir(projectPath.trimEnd());
      await mkdir(projectPath);
      const local = await GarconTestClient.connect(fixture.garcon.baseUrl, { authToken: fixture.garcon.authToken, executorId: 'local' });
      try {
        const localProvider = await local.createOpenAiProvider(fixture.fakeProviders.openAi.baseUrl);
        const chatIds = new Map<string, string>();
        const localPrompt = 'Synthetic scopedneedle controlleronlyprompt';
        const workerPrompt = 'Synthetic scopedneedle workeronlyprompt';
        for (const { runtime, executorId, provider, verb } of [
          { runtime: 'controller', executorId: remoteId, provider: agent.provider, verb: 'start' },
          { runtime: 'executor', executorId: 'local', provider: localProvider, verb: 'start-async' },
        ] as const) {
          const catalog = await runCli(fixture, ['list', 'providers', '--executor', executorId, '--json'], runtime);
          expect(catalog, catalog.stderr).toMatchObject({ exitCode: 0, stderr: '' });
          const providerIds = JSON.parse(catalog.stdout).providers.map((entry: { id: string }) => entry.id);
          expect(providerIds).toContain(provider.providerId);
          expect(providerIds).not.toContain(executorId === 'local' ? agent.provider.providerId : localProvider.providerId);

          const args = [verb, '--executor', executorId, '--agent', agent.agentId, '--provider', provider.providerId,
            '--endpoint', provider.endpointId, '--model', provider.model, '--json',
            executorId === 'local' ? localPrompt : workerPrompt];
          for (const cwd of [[], ['--cwd', 'relative-project']]) {
            const denied = await runCli(fixture, [...args, ...cwd], runtime);
            expect(denied).toMatchObject({ exitCode: 2, stdout: '' });
            expect(denied.stderr).toContain('explicit absolute --cwd');
          }
          const started = await runCli(fixture, [...args, '--cwd', projectPath], runtime);
          expect(started, started.stderr).toMatchObject({ exitCode: 0, stderr: '' });
          const receipt = JSON.parse(started.stdout).receipt;
          chatIds.set(executorId, receipt.chatId);
          await fixture.client.waitForTurnTerminal(receipt.chatId, receipt.turnId);
          const snapshot = await fixture.client.getChatSnapshot(receipt.chatId);
          expect(effectiveExecutorId(snapshot.chat.executorId)).toBe(executorId);
          expect(snapshot.chat.projectPath).toBe(projectPath);
          const binding = await waitForPersistedNativeSession({ directories: fixture.dirs, chatId: receipt.chatId, agentId: agent.agentId });
          const lookup = await runCli(fixture, ['lookup-native-session', binding.agentSessionId!, '--executor', executorId], runtime);
          expect(lookup).toEqual({ exitCode: 0, stdout: `${receipt.chatId}\n`, stderr: '' });
          const wrongTarget = await runCli(fixture, ['lookup-native-session', binding.agentSessionId!, '--executor', executorId === 'local' ? remoteId : 'local'], runtime);
          expect(wrongTarget).toMatchObject({ exitCode: 2, stdout: '' });
          expect(wrongTarget.stderr).toContain('NATIVE_SESSION_NOT_FOUND');
          const resumed = await runCli(fixture, ['resume', receipt.chatId, '--model', provider.model, 'Synthetic owned continuation'], runtime);
          expect(resumed, resumed.stderr).toMatchObject({ exitCode: 0, stderr: '' });
          expect(effectiveExecutorId((await fixture.client.getChatSnapshot(receipt.chatId)).chat.executorId)).toBe(executorId);
        }

        const offline = await fixture.client.post<{ id: string }>('/api/v1/executors', {
          label: 'Synthetic offline target', direction: 'executor-connects',
        });
        const listedExecutors = async () => {
          const result = await runCli(fixture, ['executor', 'list', '--json'], 'executor');
          expect(result, result.stderr).toMatchObject({ exitCode: 0, stderr: '' });
          const listing: { executors: Array<{ id: string }> } = JSON.parse(result.stdout);
          return listing.executors.map(entry => entry.id).sort();
        };
        expect(await listedExecutors()).toEqual(['local', remoteId, offline.id].sort());
        const before = (await fixture.client.listChats()).sessions.length;
        for (const id of [offline.id, '11111111-1111-4111-8111-111111111111']) {
          for (const runtime of ['controller', 'executor'] as const) {
            for (const args of [['list', 'agents', '--json'], ['start-async', '--cwd', fixture.dirs.project,
              '--agent', agent.agentId, '--model', agent.provider.model, 'Synthetic unavailable target']]) {
              const result = await runCli(fixture, [...args, '--executor', id], runtime);
              expect(result.exitCode, result.stderr).not.toBe(0);
              expect(result.stdout).toBe('');
              expect(result.stderr).toMatch(/EXECUTOR_(UNAVAILABLE|NOT_FOUND)/u);
            }
          }
        }
        expect((await fixture.client.listChats()).sessions.length).toBe(before);

        const workerChat = chatIds.get(remoteId)!;
        const localChat = chatIds.get('local')!;
        const expectedPrompts = new Map([[workerChat, workerPrompt], [localChat, localPrompt]]);
        const catalog = async (runtime: 'controller' | 'executor', offset = 0) => {
          const result = await runCli(fixture, ['chats', '--limit', '100', '--offset', String(offset), '--json'], runtime);
          expect(result, result.stderr).toMatchObject({ exitCode: 0, stderr: '' });
          return JSON.parse(result.stdout) as { page: ChatSearchResponse['page']; chats: { chatId: string }[] };
        };
        const search = async () => {
          const result = await runCli(fixture, ['search', 'scopedneedle', '--snippets', '20', '--role', 'user', '--json'], 'executor');
          expect(result, result.stderr).toMatchObject({ exitCode: 0, stderr: '' });
          return JSON.parse(result.stdout) as Pick<ChatSearchResponse, 'page' | 'index' | 'results'> & { candidateChatCount: number };
        };
        const denied = async (args: string[]) => {
          const result = await runCli(fixture, args, 'executor');
          expect(result).toMatchObject({ exitCode: 3, stdout: '' });
          expect(result.stderr).toContain('CLI_ACCESS_DENIED');
        };
        await fixture.client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
        await fixture.client.waitForSearchPhase(['ready'], { timeoutMs: 30_000 });
        const indexed = await fixture.client.waitForChatSearch(
          { query: 'scopedneedle', chatIds: [workerChat, localChat], mode: 'page', snippetLimit: 3 },
          result => result.index.indexedChatCount === 2 && result.index.pendingChatCount === 0
            && result.results.length === 2 && result.results.every(hit =>
              hit.snippets.some(snippet => snippet.role === 'user' && snippet.text.includes(expectedPrompts.get(hit.chatId)!))),
          { timeoutMs: 30_000 },
        );
        const workspaceRoute = '/api/v1/script-permissions/workspace';
        const beforePolicy = await fixture.client.get<WorkspaceScriptPolicySnapshot>(workspaceRoute);
        const savedPolicy = await fixture.client.put<WorkspaceScriptPolicySnapshot>(workspaceRoute, {
          ...workspacePolicyRequest(beforePolicy), initialCli: { rules: { ...beforePolicy.initialCli.rules, chat_metadata: 'allow' }, scope: 'this-executor' },
        });
        expect(savedPolicy.localScript).toEqual(beforePolicy.localScript);
        for (const workspaceRead of ['deny', 'allow'] as const) {
          await setExecutorCliPolicy(fixture.client, remoteId, {
            mode: 'custom', scope: 'all-executors',
            rules: { chat_metadata: 'allow', transcripts: 'allow', workspace_read: workspaceRead },
          });
          const allowed = workspaceRead === 'allow' ? [workerChat, localChat] : [workerChat];
          expect(await listedExecutors()).toEqual(
            (workspaceRead === 'allow' ? ['local', remoteId, offline.id] : [remoteId]).sort(),
          );
          const localAnchor = indexed.results.find(hit => hit.chatId === localChat)!.snippets[0].ordinal;
          const read = await runCli(fixture, ['read', localChat, String(localAnchor), '--json'], 'executor');
          expect(read, read.stderr).toMatchObject({ exitCode: 0 });
          expect(JSON.parse(read.stdout)).toMatchObject({ chatId: localChat, anchorOrdinal: localAnchor });
          const listed = await catalog('executor');
          expect(listed.page).toMatchObject({ total: allowed.length, hasMore: false, nextOffset: null });
          expect(listed.chats.map(entry => entry.chatId).sort()).toEqual([...allowed].sort());
          const found = await search();
          expect(found.candidateChatCount).toBe(allowed.length);
          expect(found.page).toMatchObject({ total: allowed.length, hasMore: false, nextOffset: null });
          expect(found.index).toEqual({
            indexedChatCount: allowed.length, pendingChatCount: 0, failedChatCount: 0,
            unindexedChatCount: 0, unsupportedChatCount: 0, resultsTruncated: false,
            failedChats: [], failedChatsOmittedCount: 0,
          });
          expect(found.results.map(hit => hit.chatId).sort()).toEqual([...allowed].sort());
          for (const hit of found.results) {
            expect(hit.snippets).toContainEqual(expect.objectContaining({
              role: 'user', text: expect.stringContaining(expectedPrompts.get(hit.chatId)!),
            }));
            expect(hit.snippets.map(snippet => snippet.text).join('\n'))
              .not.toContain(hit.chatId === workerChat ? localPrompt : workerPrompt);
          }
        }
        const parity = async (args: string[]) => {
          const direct = await runCli(fixture, args, 'controller');
          const forwarded = await runCli(fixture, args, 'executor');
          expect(forwarded, `${args.join(' ')}: ${forwarded.stderr}`).toMatchObject({
            exitCode: direct.exitCode, stdout: direct.stdout, stderr: direct.stderr,
          });
          return direct;
        };
        const hits = await parity(['search', 'scopedneedle', '--snippets', '20', '--role', 'user', '--json']);
        expect(hits.exitCode, hits.stderr).toBe(0);
        const noTools = await parity(['search', 'scopedneedle', '--role', 'tool', '--json']);
        expect(noTools.exitCode, noTools.stderr).toBe(0);
        expect(JSON.parse(noTools.stdout).results).toEqual([]);
        const anchorOrdinal = (JSON.parse(hits.stdout) as Pick<ChatSearchResponse, 'results'>).results
          .find(hit => hit.chatId === workerChat)!.snippets[0].ordinal;
        for (const args of [
          ['chats', '--limit', '100', '--json'],
          ['read', workerChat, String(anchorOrdinal), '--json'],
        ]) expect((await parity(args)).exitCode, args.join(' ')).toBe(0);
        for (const args of [
          ['chats', '--filter', 'status:synthetic', '--json'],
          ['search', 'scopedneedle', '--filter', 'status:synthetic', '--json'],
        ]) {
          const refused = await parity(args);
          expect(refused.exitCode, args.join(' ')).not.toBe(0);
          expect(refused.stderr, args.join(' ')).toContain('invalid chat filter token: status:synthetic');
        }
        const missing = ['read', '1999999999999999', '1', '--json'];
        expect((await parity(missing)).exitCode, missing.join(' ')).not.toBe(0);
        for (const operation of ['retired-chat-list', 'retired-chat-messages'] as const) {
          for (const role of ['controller', 'executor'] as const) {
            const refused = await invokeCliProbe<{ status: number; body: unknown }>(
              cliConfigDir(fixture, role), role, operation, { body: '' },
            );
            expect(refused, `${operation} ${role}`).toEqual(role === 'controller' ? { status: 404, body: null } : {
              status: 403,
              body: {
                success: false, errorCode: 'CLI_ACCESS_DENIED',
                error: 'This operation is not available through the CLI gateway', retryable: false,
              },
            });
          }
        }
        await setExecutorCliPolicy(fixture.client, remoteId, { mode: 'custom', ...savedPolicy.initialCli });
        expect(await catalog('executor')).toMatchObject({ page: { total: 1 }, chats: [{ chatId: workerChat }] });
        expect(await catalog('executor', 1)).toMatchObject({ page: { total: 1, hasMore: false }, chats: [] });
        expect(await catalog('controller')).toMatchObject({ page: { total: 2 } });
        const workerRecord = async () => (await local.listChats()).sessions.find(row => row.id === workerChat)!;
        const workerBefore = await workerRecord();
        for (const args of [
          ['search', 'scopedneedle', '--json'],
          ['read', workerChat, '1', '--json'],
          ['rename', workerChat, 'Denied synthetic rename'],
          ['pin', workerChat],
          ['archive', workerChat],
          ['set-tags', workerChat, '--tag', 'denied'],
          ['set-parent', workerChat, localChat],
        ]) await denied(args);
        expect(await workerRecord()).toMatchObject({
          title: workerBefore.title, tags: workerBefore.tags, parentChatId: workerBefore.parentChatId,
          isPinned: false, isArchived: false,
        });

        await setExecutorCliPolicy(fixture.client, remoteId, {
          mode: 'custom', rules: { chat_metadata: 'allow', transcripts: 'allow', workspace_read: 'allow', maintenance: 'allow' },
          scope: 'this-executor',
        });
        const result = await search();
        expect(result).toMatchObject({ candidateChatCount: 1, page: { total: 1 }, results: [{ chatId: workerChat }] });
        const anchor = result.results[0].snippets[0].ordinal;
        const read = await runCli(fixture, ['read', workerChat, String(anchor), '--json'], 'executor');
        expect(read, read.stderr).toMatchObject({ exitCode: 0, stderr: '' });
        expect(JSON.parse(read.stdout)).toMatchObject({ chatId: workerChat, anchorOrdinal: anchor });
        await denied(['read', localChat, '1', '--json']);
        await denied(['set-parent', workerChat, localChat]);
        await denied(['set-parent', localChat, workerChat]);
        await local.put('/api/v1/chats/parent', { chatId: workerChat, parentChatId: localChat });
        await denied(['set-parent', workerChat, '--clear']);
        expect((await workerRecord()).parentChatId).toBe(localChat);
        await setExecutorCliPolicy(fixture.client, remoteId, {
          mode: 'custom', rules: { chat_metadata: 'allow', transcripts: 'allow', workspace_read: 'allow' }, scope: 'all-executors',
        });
        expect(await catalog('executor')).toMatchObject({ page: { total: 2 } });
        const forbiddenLegacy = await fixture.client.patch(`/api/v1/executors/${remoteId}`, { allowControllerCli: true })
          .then(() => null, (error: unknown) => error);
        expect(forbiddenLegacy).toMatchObject({ status: 409 });
        await setExecutorCliPolicy(fixture.client, remoteId, { mode: 'off' }, true);
        const off = await runCli(fixture, ['chats', '--json'], 'executor');
        expect(off).toMatchObject({ exitCode: 3, stdout: '' });
        expect(off.stderr).toContain('HTTP 403');
        expect(await catalog('controller')).toMatchObject({ page: { total: 2 } });
      } finally { await local.close(); }
    }, { executionBackend, projectRoots: 'shared' });
  }, 120_000);
}

for (const executionBackend of remoteBackendsForTrace()) {
  test(`browser commands reach the browser routes through the gateway without a browser (${executionBackend})`, async () => {
    await withCliFixture(`executor-cli-browser-${executionBackend}`, async fixture => {
      const executorId = fixture.client.executorId;
      const tabId = 'synthetic-missing-tab';
      const replies = new Map<string, Awaited<ReturnType<typeof runCli>>>();
      for (const command of [
        ['tabs'],
        ['open', 'http://127.0.0.1:9/'],
        ['close', tabId],
        ['navigate', tabId, 'http://127.0.0.1:9/'],
        ['release', tabId],
        ['dialog', tabId, 'dismiss', '--dialog-id', 'synthetic-dialog'],
        ['snapshot', tabId],
      ]) {
        const args = ['browser', ...command, '--executor', executorId, '--json'];
        const direct = await runCli(fixture, args, 'controller');
        expect(await runCli(fixture, args, 'executor'), command[0]).toEqual(direct);
        replies.set(command[0]!, direct);
      }
      expect(replies.get('tabs')).toMatchObject({ exitCode: 0, stderr: '' });
      expect(JSON.parse(replies.get('tabs')!.stdout)).toMatchObject({ tabs: [] });
      expect(replies.get('open')).toMatchObject({ exitCode: 3, stdout: '' });
      const openError = replies.get('open')!.stderr;
      expect(openError).toContain('HTTP 503, BROWSER_UNAVAILABLE');
      expect(openError).not.toContain('missing-browser');
      expect(replies.get('dialog')!.stderr).toContain('HTTP 404, BROWSER_TAB_NOT_FOUND');
      for (const command of ['navigate', 'release', 'dialog', 'snapshot']) {
        expect(replies.get(command), command).toMatchObject({ exitCode: 3, stdout: '' });
      }
    }, {
      executionBackend,
      resolveServerEnvironment: directories => ({ GARCON_BROWSER_EXECUTABLE: join(directories.root, 'missing-browser') }),
    });
  }, 60_000);
}
