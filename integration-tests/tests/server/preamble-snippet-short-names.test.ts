import { describe, expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import type {
  PreamblesMutationResponse,
  PreamblesSnapshot,
} from '../../../contract/preambles.js';
import type {
  ExpandSnippetResponse,
  SnippetsMutationResponse,
  SnippetsSnapshot,
} from '../../../contract/snippets.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

describe('preamble snippet short names', () => {
  test('expands named preambles with preamble semantics and enforces one namespace', async () => {
    await withIntegrationFixture('preamble-snippet-short-names', async (fixture) => {
      const catalog = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
      const unmatchedProject = join(fixture.executionDirs.project, 'unmatched');
      await mkdir(unmatchedProject);
      const created = await fixture.client.post<PreamblesMutationResponse>('/api/v1/preambles', {
        expectedRevision: catalog.revision,
        preamble: {
          enabled: false,
          title: 'Manual context',
          snippetShortName: 'manual_context',
          content: 'Chat {{chat_id}} / {{arguments}} / {{project_path}} / \\{{chat_id}}',
          scope: {
            type: 'project-paths',
            rules: [{ executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, includeNested: false }],
          },
          agentIds: ['codex'],
          tagFilter: { mode: 'all', tags: ['manual'] },
        },
      });
      const preamble = created.snapshot.preambles.find(
        (entry) => entry.snippetShortName === 'manual_context',
      );
      if (!preamble) throw new Error('Named preamble was not persisted');
      const chatId = fixture.newChatId();

      const expanded = await fixture.client.post<ExpandSnippetResponse>(
        '/api/v1/snippets/expand',
        {
          shortName: 'manual_context',
          arguments: { type: 'value', value: 'ignored' },
          context: {
            type: 'new-chat', executorId: fixture.client.executorId,
            chatId,
            projectPath: unmatchedProject,
          },
        },
      );
      expect(expanded).toEqual({
        success: true,
        source: 'preamble',
        sourceId: preamble.id,
        sourceUpdatedAt: preamble.updatedAt,
        shortName: 'manual_context',
        contextExecutorId: fixture.client.executorId,
        contextProjectPath: unmatchedProject,
        expandedText: `Chat ${chatId} / {{arguments}} / {{project_path}} / {{chat_id}}`,
      });

      const snippets = await fixture.client.get<SnippetsSnapshot>('/api/v1/snippets');
      expect(await rejectionOf(fixture.client.post('/api/v1/snippets', {
        expectedRevision: snippets.revision,
        snippet: {
          shortName: 'manual_context',
          template: 'Conflicting snippet',
          defaultArguments: '',
        },
      }))).toMatchObject({
        status: 409,
        body: { errorCode: 'SNIPPET_NAME_CONFLICT' },
      });

      const saved = await fixture.client.post<SnippetsMutationResponse>('/api/v1/snippets', {
        expectedRevision: snippets.revision,
        snippet: { shortName: 'saved', template: 'Saved snippet', defaultArguments: '' },
      });
      expect(await rejectionOf(fixture.client.post('/api/v1/preambles', {
        expectedRevision: created.snapshot.revision,
        preamble: {
          enabled: true,
          title: 'Conflicting preamble',
          snippetShortName: 'saved',
          content: 'Conflicting preamble',
          scope: { type: 'global' },
        },
      }))).toMatchObject({
        status: 409,
        body: { errorCode: 'PREAMBLE_SNIPPET_NAME_CONFLICT' },
      });
      expect(saved.snapshot.snippets).toHaveLength(1);

      await fixture.restartGarcon();
      expect(await fixture.client.post<ExpandSnippetResponse>('/api/v1/snippets/expand', {
        shortName: 'manual_context',
        arguments: { type: 'default' },
        context: { type: 'new-chat', executorId: fixture.client.executorId, chatId, projectPath: unmatchedProject },
      })).toMatchObject({
        source: 'preamble',
        sourceId: preamble.id,
        expandedText: `Chat ${chatId} / {{arguments}} / {{project_path}} / {{chat_id}}`,
      });
    });
  });

  test('keeps built-in script names optional across updates and namespace changes', async () => {
    await withIntegrationFixture('script-preamble-short-names', async (fixture) => {
      const snapshot = () => fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
      const amp = async () => {
        const current = await snapshot();
        const entry = current.preambles.find((entry) => entry.title === 'Script: garcon-amp');
        if (!entry) throw new Error('Missing built-in Amp script');
        return { current, entry };
      };
      const saveAmp = async (name?: string) => {
        const { current, entry } = await amp();
        return fixture.client.put<PreamblesMutationResponse>('/api/v1/preambles', {
          expectedRevision: current.revision,
          id: entry.id,
          preamble: {
            enabled: entry.enabled,
            title: entry.title,
            content: entry.content,
            script: entry.script,
            scope: entry.scope,
            agentIds: entry.agentIds,
            tagFilter: entry.tagFilter,
            ...(name === undefined ? {} : { snippetShortName: name }),
          },
        });
      };
      expect((await amp()).entry.snippetShortName).toBe('amp');
      expect((await snapshot()).preambles.find((entry) => entry.title === 'Script: all calls')?.snippetShortName).toBeUndefined();

      await saveAmp('custom');
      await fixture.restartGarcon();
      expect((await amp()).entry).toMatchObject({ builtIn: true, snippetShortName: 'custom' });
      await saveAmp(undefined);
      await fixture.restartGarcon();
      expect((await amp()).entry.snippetShortName).toBeUndefined();
      await saveAmp('amp');
      expect((await amp()).entry.snippetShortName).toBe('amp');

      const snippets = await fixture.client.get<SnippetsSnapshot>('/api/v1/snippets');
      const createAmp = () => fixture.client.post<SnippetsMutationResponse>('/api/v1/snippets', {
        expectedRevision: snippets.revision,
        snippet: { shortName: 'amp', template: 'User-owned Amp name', defaultArguments: '' },
      });
      expect(await rejectionOf(createAmp())).toMatchObject({
        status: 409,
        body: { errorCode: 'SNIPPET_NAME_CONFLICT', error: expect.stringContaining('Script: garcon-amp') },
      });
      await saveAmp(undefined);
      const taken = await createAmp();
      expect((await amp()).entry.snippetShortName).toBeUndefined();
      await fixture.restartGarcon();
      expect((await amp()).entry.snippetShortName).toBeUndefined();
      const owned = taken.snapshot.snippets.find((entry) => entry.shortName === 'amp');
      if (!owned) throw new Error('Missing user snippet that took the shipped name');
      await fixture.client.put<SnippetsMutationResponse>('/api/v1/snippets', {
        expectedRevision: taken.snapshot.revision,
        id: owned.id,
        snippet: { shortName: 'other', template: owned.template, defaultArguments: owned.defaultArguments },
      });
      await fixture.restartGarcon();
      expect((await amp()).entry.snippetShortName).toBeUndefined();
    });
  });
});
