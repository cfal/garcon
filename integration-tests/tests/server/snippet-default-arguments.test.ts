import { describe, expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ExpandPreambleResponse, PreamblesMutationResponse, PreamblesSnapshot } from '../../../contract/preambles.js';
import { seedCurrentWorkspace } from '../../support/current-workspace.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const createdAt = '2026-01-01T00:00:00.000Z';

describe('snippet default arguments', () => {
  test('migrates, resolves omission, preserves explicit empty, and survives restart', async () => {
    await withIntegrationFixture(
      'snippet-default-arguments',
      async (fixture) => {
        const snippetsPath = join(fixture.dirs.workspace, 'snippets.json');
        const backup = await readFile(snippetsPath, 'utf8');
        expect(JSON.parse(backup).version).toBe(1);
        const initial = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
        const review = initial.preambles.find(entry => entry.snippetShortName === 'review');
        if (!review) throw new Error('Missing imported prompt');
        expect(review).toMatchObject({ title: 'review', enabled: false, createdAt });
        expect(review.id).not.toBe('snippet-review');
        const updated = await fixture.client.put<PreamblesMutationResponse>('/api/v1/preambles', {
          expectedRevision: initial.revision,
          id: review.id,
          preamble: {
            title: review.title, enabled: false, scope: review.scope,
            snippetShortName: 'review', content: review.content, defaultArguments: 'staged\nchanges',
          },
        });
        const prospectiveChatId = fixture.newChatId();

        const omitted = await fixture.client.post<ExpandPreambleResponse>(
          '/api/v1/preambles/expand',
          {
            id: 'review',
            arguments: { type: 'default' },
            context: {
              type: 'new-chat', executorId: fixture.client.executorId,
              chatId: prospectiveChatId,
              projectPath: fixture.executionDirs.project,
            },
          },
        );
        expect(omitted.expandedText).toBe(`Review staged\nchanges in ${fixture.executionDirs.project}`);

        const explicitEmpty = await fixture.client.post<ExpandPreambleResponse>(
          '/api/v1/preambles/expand',
          {
            id: 'review',
            arguments: { type: 'value', value: '' },
            context: {
              type: 'new-chat', executorId: fixture.client.executorId,
              chatId: prospectiveChatId,
              projectPath: fixture.executionDirs.project,
            },
          },
        );
        expect(explicitEmpty.expandedText).toBe(`Review  in ${fixture.executionDirs.project}`);

        for (const argumentsInput of ['', { type: 'unknown' }]) {
          expect(await rejectionOf(
            fixture.client.post('/api/v1/preambles/expand', {
              id: 'review',
              arguments: argumentsInput,
              context: {
                type: 'new-chat', executorId: fixture.client.executorId,
                chatId: prospectiveChatId,
                projectPath: fixture.executionDirs.project,
              },
            }),
          )).toMatchObject({
            status: 400,
            body: { errorCode: 'PREAMBLE_VALIDATION_FAILED' },
          });
        }

        expect((await fixture.client.listChats()).sessions).not.toContainEqual(
          expect.objectContaining({ id: prospectiveChatId }),
        );
        expect(await rejectionOf(
          fixture.client.post('/api/v1/preambles/expand', {
            id: 'review',
            arguments: { type: 'default' },
            context: { type: 'project', projectPath: fixture.executionDirs.project },
          }),
        )).toMatchObject({
          status: 400,
          body: { errorCode: 'PREAMBLE_VALIDATION_FAILED' },
        });

        await fixture.restartGarcon();
        const restarted = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
        expect(restarted).toEqual(updated.snapshot);
        expect(await readFile(snippetsPath, 'utf8')).toBe(backup);
        expect(
          await fixture.client.post<ExpandPreambleResponse>('/api/v1/preambles/expand', {
            id: 'review',
            arguments: { type: 'default' },
            context: {
              type: 'new-chat', executorId: fixture.client.executorId,
              chatId: prospectiveChatId,
              projectPath: fixture.executionDirs.project,
            },
          }),
        ).toMatchObject({
          expandedText: `Review staged\nchanges in ${fixture.executionDirs.project}`,
        });
      },
      {
        prepareControllerWorkspace: async ({ workspace }) => {
          await seedCurrentWorkspace(workspace);
          await writeFile(
            join(workspace, 'snippets.json'),
            JSON.stringify({
              version: 1,
              revision: 7,
              snippets: [
                {
                  id: 'snippet-review',
                  shortName: 'review',
                  template: 'Review {{arguments}} in {{project_path}}',
                  createdAt,
                  updatedAt: createdAt,
                },
              ],
            }),
            { mode: 0o644 },
          );
        },
      },
    );
  });
});
