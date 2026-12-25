import { runInNewContext } from 'node:vm';
import { describe, expect, it } from 'bun:test';
import { SNIPPET_EXPANDED_MAX_LENGTH, snippetTemplateUsesChatId, snippetTemplateUsesProjectPath, normalizeSnippetsSnapshot } from '../snippets.js';
import {
  ScheduledSnippetBoundaryError,
  SnippetExpansionError,
  expandScheduledSnippetTemplate,
  expandSnippetTemplate,
} from '../snippet-template.js';
import { TEMPLATE_VALIDATION_VALUES } from '../template-tokens.js';

it('accepts a snippets snapshot from another realm', () => {
  const expected = {
    revision: 1,
    snippets: [
      {
        id: 'snippet-review',
        shortName: 'review',
        template: 'Review {{arguments}} in {{project_path}}',
        defaultArguments: 'the API',
        createdAt: '2029-01-01T00:00:00.000Z',
        updatedAt: '2029-01-01T00:00:00.000Z',
      },
    ],
  };
  const snapshot = runInNewContext('JSON.parse(snapshotJson)', {
    snapshotJson: JSON.stringify(expected),
  });

  expect(Object.getPrototypeOf(snapshot)).not.toBe(Object.prototype);
  expect(normalizeSnippetsSnapshot(snapshot)).toEqual(expected);
});

describe('snippetTemplateUsesProjectPath', () => {
  it('detects an unescaped project path token', () => {
    expect(snippetTemplateUsesProjectPath('Review in {{project_path}}')).toBe(true);
    expect(snippetTemplateUsesProjectPath('{{project_path}}')).toBe(true);
  });

  it('ignores templates without the token', () => {
    expect(snippetTemplateUsesProjectPath('Review {{arguments}}')).toBe(false);
    expect(snippetTemplateUsesProjectPath('No tokens here')).toBe(false);
    expect(snippetTemplateUsesProjectPath('')).toBe(false);
  });

  it('ignores escaped tokens', () => {
    expect(snippetTemplateUsesProjectPath('Keep \\{{project_path}} literal')).toBe(false);
    expect(
      snippetTemplateUsesProjectPath('\\{{project_path}} and {{project_path}}'),
    ).toBe(true);
  });
});

describe('snippetTemplateUsesChatId', () => {
  it('detects only unescaped chat ID tokens', () => {
    expect(snippetTemplateUsesChatId('Send from {{chat_id}}')).toBe(true);
    expect(snippetTemplateUsesChatId('Keep \\{{chat_id}} literal')).toBe(false);
    expect(snippetTemplateUsesChatId('Review {{arguments}}')).toBe(false);
  });
});

describe('shared snippet templates', () => {
  it('expands immediate and scheduled templates', () => {
    const context = { ...TEMPLATE_VALIDATION_VALUES, chat_id: 'chat-a' };
    expect(
      expandSnippetTemplate('Chat {{chat_id}}: {{arguments}} in {{project_path}}', {
        arguments: 'API',
        projectPath: '/repo',
        context,
      }),
    ).toBe('Chat chat-a: API in /repo');
    expect(
      expandScheduledSnippetTemplate('{{arguments}} for {{chat_id}} \\{{chat_id}}', {
        arguments: '{{chat_id}}',
        projectPath: '/repo',
      }),
    ).toBe('\\{{chat_id}} for {{chat_id}} \\{{chat_id}}');
  });

  it('throws typed expansion-too-long and scheduled-boundary errors', () => {
    expect(() =>
      expandSnippetTemplate('{{arguments}}{{arguments}}', {
        arguments: 'x'.repeat(SNIPPET_EXPANDED_MAX_LENGTH),
        projectPath: '/repo',
        context: TEMPLATE_VALIDATION_VALUES,
      }),
    ).toThrow(
      expect.objectContaining({
        constructor: SnippetExpansionError,
        code: 'SNIPPET_EXPANSION_TOO_LONG',
      }),
    );

    expect(() =>
      expandScheduledSnippetTemplate('{{arguments}}{{chat_id}}', {
        arguments: 'report\\',
        projectPath: '/repo',
      }),
    ).toThrow(
      expect.objectContaining({
        constructor: ScheduledSnippetBoundaryError,
        code: 'SNIPPET_VALIDATION_FAILED',
      }),
    );
  });
});
