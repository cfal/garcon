import { expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ReadTextResponse } from '../../../contract/file-contracts.js';
import type { StartChatCommandResponse } from '../../../contract/chat-command-contracts.js';
import type { ShareChatResponse, ShareStatusResponse } from '../../../contract/share-types.js';
import { discoverRuntime } from '../../../legacy/cli/discovery.js';
import {
  SHARED_CHAT_RATE_LIMIT_MAX_REQUESTS,
  SHARED_CHAT_RATE_LIMIT_WINDOW_MS,
} from '../../../legacy/server/controller/routes/shares.js';
import { cliConfigDir, cliImplementation, withCliFixture, runCli } from '../../support/cli-fixture.js';
import { inspectCliContext } from '../../support/ipc-cli-probe.js';

for (const basePath of ['', '/garcon', '/tools/garcon']) {
  for (const executionBackend of ['in-process', 'remote-controller-dials', 'remote-executor-dials'] as const) {
    test(`runtime mount ${basePath || '/'}: HTTP, WebSocket, shares and CLI (${executionBackend})`, async () => {
      await withCliFixture(`runtime-mount-${basePath}-${executionBackend}`, async fixture => {
        const baseUrl = fixture.garcon.baseUrl;
        const origin = new URL(baseUrl).origin;
        const request = (path: string, init?: RequestInit) => fetch(`${baseUrl}${path}`, init);
        expect(new URL(baseUrl).pathname).toBe(basePath || '/');
        if (basePath) {
          for (const method of ['GET', 'HEAD']) {
            const redirect = await request('?source=test', { method, redirect: 'manual' });
            expect(redirect.status).toBe(308);
            expect(redirect.headers.get('location')).toBe(`${basePath}/?source=test`);
          }
          for (const path of ['/', '/api/v1/auth/status', '/ws', `${basePath}-other/`, '/_app/version.json']) {
            expect((await fetch(origin + path)).status).toBe(404);
          }
        }
        expect((await request('/api/v1/chats')).status).toBe(401);
        expect((await request('/api/v1/auth/status')).status).toBe(200);
        const chatId = fixture.newChatId();
        await writeFile(join(fixture.executionDirs.project, 'mounted.txt'), 'Synthetic mounted content');
        const start = fixture.client.directStartRequest({ chatId, content: 'Synthetic mounted turn',
          projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi });
        const { started, turn } = await fixture.client.observeInteractiveStart(start, async () => {
          const started = await fixture.client.fetch('/api/v1/chats/start', {
            method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(start),
          });
          expect(started.status).toBe(202);
          const turn: StartChatCommandResponse = await started.json();
          return { accepted: turn, value: { started, turn } };
        });
        expect(started.headers.get('location')).toBe(`${basePath}/api/v1/chats/turn-receipt?chatId=${chatId}&turnId=${turn.turnId}`);
        await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
        const receipt = await fetch(new URL(started.headers.get('location')!, baseUrl), {
          headers: { Authorization: `Bearer ${fixture.garcon.authToken}` },
        });
        expect(receipt.status).toBe(200);
        const filePath = `/api/v1/files/text?${new URLSearchParams({ chatId, path: 'mounted.txt' })}`;
        const file = await fixture.client.get<ReadTextResponse>(filePath);
        expect(file.content).toBe('Synthetic mounted content');
        await fixture.client.put(filePath, { content: 'Synthetic saved content', expectedRevision: file.revision, conflictResolution: 'reject' });
        expect(await readFile(join(fixture.executionDirs.project, 'mounted.txt'), 'utf8')).toBe('Synthetic saved content');
        expect(await (await fixture.client.fetch(filePath.replace('/text?', '/content?'))).text()).toBe('Synthetic saved content');

        const share = await fixture.client.post<ShareChatResponse>('/api/v1/chats/share', { chatId });
        expect(share.shareUrl).toBe(`${basePath}/shared/${share.shareToken}`);
        expect(await fixture.client.get<ShareStatusResponse>(`/api/v1/chats/share/status?chatId=${chatId}`))
          .toMatchObject({ isShared: true, shareUrl: share.shareUrl });
        const shared = await fetch(origin + share.shareUrl, { headers: { Accept: 'text/html' } });
        const sharedHtml = await shared.text();
        expect(sharedHtml).toContain(`${basePath}/shared/llm/${share.shareToken}`);
        expect(sharedHtml).toContain(`${origin}${share.shareUrl}`);
        expect(shared.headers.get('link')).toContain(`${basePath}/shared/llm/`);
        expect(await (await request(`/shared/llm/${share.shareToken}`)).text()).toContain('Synthetic mounted turn');
        expect((await request(`/api/v1/shared?token=${share.shareToken}`)).status).toBe(200);
        const missingShare = await request('/api/v1/shared');
        const unknownShare = await request('/api/v1/shared?token=synthetic-unknown-token');
        expect(missingShare.status).toBe(404);
        expect(unknownShare.status).toBe(404);
        expect(await missingShare.text()).toBe(await unknownShare.text());
        // The burst proves the real listener passes its client address to the limiter.
        let probe = await request('/api/v1/shared?token=synthetic-unknown-token');
        for (let attempt = 0; attempt < SHARED_CHAT_RATE_LIMIT_MAX_REQUESTS && probe.status === 404; attempt++) {
          probe = await request('/api/v1/shared?token=synthetic-unknown-token');
        }
        expect(probe.status).toBe(429);
        expect(probe.headers.get('retry-after')).toBe(String(SHARED_CHAT_RATE_LIMIT_WINDOW_MS / 1_000));
        // The page and plain-text routes share that budget.
        expect((await request(`/shared/llm/${share.shareToken}`)).status).toBe(429);
        expect((await fetch(origin + share.shareUrl, { headers: { Accept: 'text/html' } })).status).toBe(429);

        const checkDiscovery = async () => {
          if (cliImplementation('controller') === 'rust') {
            expect(new URL(fixture.garcon.baseUrl).pathname).toBe(basePath || '/');
            expect((await inspectCliContext(fixture, 'controller')).target).toBe('local');
          } else {
            const discovery = await discoverRuntime({ configDir: cliConfigDir(fixture, 'controller'), runtime: 'controller' });
            expect(new URL(discovery.baseUrl).pathname).toBe(basePath || '/');
          }
        };
        await checkDiscovery();
        for (const runtime of (executionBackend === 'in-process' ? ['controller'] : ['controller', 'executor']) as ('controller' | 'executor')[]) {
          const result = await runCli(fixture, ['chats', '--json'], runtime);
          expect(result, result.stderr).toMatchObject({ exitCode: 0, stderr: '' });
          expect(result.stdout).toContain(chatId);
        }
        if (basePath === '/tools/garcon' && executionBackend === 'in-process') {
          await fixture.restartGarcon();
          await checkDiscovery();
          expect((await runCli(fixture, ['chats', '--json'])).stdout).toContain(chatId);
        }
      }, { executionBackend, serverEnvironment: { GARCON_BASE_PATH: basePath } });
    }, 90_000);
  }
}
