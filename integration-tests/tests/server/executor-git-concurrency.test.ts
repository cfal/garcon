import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ExecutionGitResults } from '../../../contract/git-execution.js';
import type { ReadTextResponse } from '../../../contract/file-contracts.js';
import type { ExecutorSnapshot } from '../../../contract/executors.js';
import type { TerminalCreateResponse, TerminalListResponse, TerminalStreamServerMessage } from '../../../contract/terminal.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { initializeFixtureRepository } from '../../support/git-fixture.js';

for (const executionBackend of ['remote-controller-dials', 'remote-executor-dials'] as const) {
  test(`Git bodies coexist with Files, PTY output and chat on paired lanes (${executionBackend})`, async () => {
    await withIntegrationFixture(`git-concurrency-${executionBackend}`, async fixture => {
      const { client, executionDirs, directAgents } = fixture;
      const executorId = client.executorId;
      const project = executionDirs.project;
      await initializeFixtureRepository(project);
      const changed = Array.from({ length: 8_000 }, (_, index) => `synthetic change ${index} ${'x'.repeat(80)}\n`).join('');
      const content = 'Synthetic file payload\n'.repeat(100_000);
      await writeFile(join(project, 'example.txt'), changed);
      await writeFile(join(project, 'payload.txt'), content);
      const snapshot = await client.post<ExecutionGitResults['getWorkbenchSnapshot']>('/api/v1/git/workbench/snapshot', {
        executorId, project, mode: 'working', context: 3,
      });
      if (snapshot.status !== 'ready') throw new Error('Expected review snapshot');
      const document = { executorId, instanceId: snapshot.instanceId, documentId: snapshot.reviewSummary.documentId };
      const inventory = await client.get<TerminalListResponse>(`/api/v1/terminals?executorId=${executorId}`);
      const { terminal } = await client.post<TerminalCreateResponse>('/api/v1/terminals', {
        executorId, expectedTerminalRuntimeId: inventory.terminalRuntimeId,
        requestId: 'synthetic-shared-channel-terminal', requestedInitialWorkingDirectory: project,
      });
      const terminalId = terminal.terminalId;
      const attachmentId = crypto.randomUUID();
      const attachCursor = client.markEvents();
      client.sendTerminal({
        type: 'terminal-attach', terminalId, attachmentId, attachmentEpoch: inventory.attachmentEpoch,
        clientId: 'synthetic-browser', afterSequence: 0, intent: 'restore',
      });
      const attached = await client.waitForEvent(
        (message): message is Extract<TerminalStreamServerMessage, { type: 'terminal-attached' }> =>
          message.type === 'terminal-attached' && message.attachmentId === attachmentId,
        'terminal attached', { afterIndex: attachCursor },
      );
      if (!attached.replay.some(chunk => chunk.data.length > 0)) {
        await client.waitForEvent(
          (message): message is Extract<TerminalStreamServerMessage, { type: 'terminal-output' }> =>
            message.type === 'terminal-output' && message.attachmentId === attachmentId && message.data.length > 0,
          'terminal shell startup output', { afterIndex: attachCursor },
        );
      }
      const chatId = fixture.newChatId();
      const held = fixture.fakeProviders.openAi.holdNext({ model: directAgents.openAi.provider.model });
      const accepted = await client.startDirectChat({ chatId, projectPath: project, content: 'Synthetic mixed service turn', agent: directAgents.openAi });
      await held.received;
      const eventsBefore = client.eventRecords().length;
      const started = performance.now();
      const elapsed: Record<string, number> = {};
      const record = <T>(name: string, promise: Promise<T>): Promise<T> => promise.then(result => {
        elapsed[name] = Math.round(performance.now() - started);
        return result;
      });
      const bodies = record('gitMs', client.post<ExecutionGitResults['getReviewDocumentFileBodies']>('/api/v1/git/review-documents/files', {
        executorId, project, document, files: ['example.txt'], purpose: 'visible',
      }));
      const file = record('filesMs', client.get<ReadTextResponse>(`/api/v1/files/text?${new URLSearchParams({
        executorId, projectPath: project, path: 'payload.txt',
      })}`));
      const output = record('terminalMs', client.waitForEvent((message): message is Extract<TerminalStreamServerMessage, { type: 'terminal-output' }> =>
        message.type === 'terminal-output' && message.attachmentId === attachmentId && message.data.includes('\u001b[32mshared-channel-ready'),
      'terminal output during Git transfer', { afterIndex: eventsBefore }));
      client.sendTerminal({ type: 'terminal-input', terminalId, attachmentId, data: "stty -echo; printf '\\033[32mshared-channel-ready\\033[0m\\n'\r" });
      expect(held.releaseText('Synthetic mixed service response')).toBe(true);
      const turn = record('chatMs', client.waitForTurnTerminal(chatId, accepted.turnId));
      const [review, loaded, , finished] = await Promise.all([bodies, file, output, turn]);
      expect(review.status).toBe('ready');
      if (review.status !== 'ready') throw new Error('Expected review bodies');
      expect(review.files['example.txt'].patch).toContain('+synthetic change 7999 ');
      expect(Buffer.byteLength(review.files['example.txt'].patch!)).toBeGreaterThan(256 * 1024);
      expect(loaded.content === content).toBe(true);
      expect(finished.type).toBe('agent-run-finished');
      const { executors } = await client.get<{ executors: ExecutorSnapshot[] }>('/api/v1/executors');
      expect(executors.find(executor => executor.id === executorId)).toMatchObject({ availability: 'ready', instanceId: snapshot.instanceId });
      expect(client.eventRecords().slice(eventsBefore).filter(({ parsed }) =>
        parsed.type === 'executors-changed' && parsed.executors.some(executor => executor.id === executorId && executor.availability !== 'ready'))).toEqual([]);
      console.info('Paired-lane completion timings', { executionBackend, ...elapsed });
      await client.delete('/api/v1/terminals', { terminalId, requestId: 'synthetic-shared-channel-close' });
    }, { executionBackend, projectRoots: 'separate', serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' } });
  }, 60_000);
}
