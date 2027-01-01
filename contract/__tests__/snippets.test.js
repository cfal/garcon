import { describe, expect, it } from 'bun:test';
import { SNIPPET_EXPANDED_MAX_LENGTH } from '../snippets.js';
import {
  ScheduledSnippetBoundaryError,
  expandScheduledSnippetTemplate,
  expandSnippetTemplate,
} from '../snippet-template.js';
import { TEMPLATE_VALIDATION_VALUES, TemplateExpansionTooLongError } from '../template-tokens.js';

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
    ).toThrow(TemplateExpansionTooLongError);

    expect(() =>
      expandScheduledSnippetTemplate('{{arguments}}{{chat_id}}', {
        arguments: 'report\\',
        projectPath: '/repo',
      }),
    ).toThrow(ScheduledSnippetBoundaryError);
  });
});
