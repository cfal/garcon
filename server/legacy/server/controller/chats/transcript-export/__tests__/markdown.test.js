import { describe, expect, it } from 'bun:test';
import {
  AssistantMessage,
  BashToolUseMessage,
  CliRowMessage,
  CommandOutputMessage,
  CommandResultMessage,
  TranscriptNoticeMessage,
  ToolResultMessage,
  UserMessage,
} from '../../../../../../../common/chat-types.ts';
import { renderTranscriptExportMarkdown } from '../markdown.ts';

const AT = '2026-08-23T00:00:00.000Z';

describe('Markdown transcript export', () => {
  const context = { executorId: 'local', projectPath: '/synthetic' };
  const stdout = (content, offset = 0, outputContext = context) => new CommandOutputMessage(AT, 'command', 'stdout', 'markdown', content, outputContext, offset);
  const result = (capture = 'complete') => new CommandResultMessage(AT, 'command', {
    outcome: 'finished', exitCode: 0, signal: null, capture, cwd: { kind: 'reported', path: '/synthetic' },
  });

  it('fences literal backticks while leaving ordinary Markdown untouched', () => {
    const content = '``````\nexample\n``````';
    const document = renderTranscriptExportMarkdown(model([
      entry(1, 'conversation', new UserMessage(AT, content)),
      entry(2, 'conversation', new UserMessage(AT, content, undefined, { contentMode: 'literal' })),
    ]));
    expect(document).toContain(`## [1] User\n\n${content}\n\n## [2] User\n\n`);
    expect(document).toContain(`\n\n\`\`\`\`\`\`\`text\n${content}\n\`\`\`\`\`\`\`\n`);
  });

  it.each([
    ['unfinished', [stdout('# incomplete heading')]],
    ['incomplete', [stdout('# incomplete heading'), result('incomplete')]],
    ['truncated', [stdout('# incomplete heading'), result('truncated')]],
    ['partial tail', [stdout('# incomplete heading', 10), result()]],
    ['noncontiguous', [stdout('# incomplete heading'), stdout('suffix', 100), result()]],
    ['changed context', [stdout('# incomplete heading'), stdout('suffix', 20, { ...context, projectPath: '/different' }), result()]],
    ['publication gap', [stdout('# incomplete heading'), new TranscriptNoticeMessage(AT, 'Lost output', { type: 'publication-gap' }), result()]],
  ])('fences %s Markdown output', (_label, messages) => {
    const document = renderTranscriptExportMarkdown(model(messages.map((message, index) => entry(index + 1, 'conversation', message))));
    expect(document).toContain('```text\n# incomplete heading\n```');
  });

  it('renders complete stdout as Markdown and stderr as literal text', () => {
    const document = renderTranscriptExportMarkdown(model([
      entry(1, 'conversation', stdout('# complete heading')),
      entry(2, 'conversation', new CommandOutputMessage(AT, 'command', 'stderr', 'plain', 'diagnostic', context)),
      entry(4, 'conversation', result()),
    ]));
    expect(document).toContain('\n\n# complete heading\n\n');
    expect(document).toContain('```text\ndiagnostic\n```');
  });

  it('keeps duplicate stream records literal and preserves their original ordinals', () => {
    const document = renderTranscriptExportMarkdown(model([
      entry(2, 'conversation', stdout('# first')),
      entry(5, 'conversation', stdout('# second', 7)),
      entry(6, 'conversation', result()),
    ]));
    expect(document).toContain('## [2]');
    expect(document).toContain('## [5]');
    expect(document).toContain('```text\n# first\n```');
    expect(document).toContain('```text\n# second\n```');
  });

  it('fences a settled literal tail without interpreting its Markdown-looking contents', () => {
    const document = renderTranscriptExportMarkdown(model([
      entry(1, 'conversation', new CommandOutputMessage(AT, 'command', 'stdout', 'plain', '# retained tail',
        { executorId: 'local', projectPath: '/synthetic' }, 65_536)),
      entry(2, 'conversation', new CommandResultMessage(AT, 'command', {
        outcome: 'finished', exitCode: 0, signal: null, capture: 'truncated', cwd: { kind: 'reported', path: '/synthetic' },
      })),
    ]));
    expect(document).toContain('```text\n# retained tail\n```');
    expect(document).toContain('Output truncated');
  });

  it('retains literal command input, both streams, and status without interpreting markup', () => {
    const document = renderTranscriptExportMarkdown(model([
      entry(1, 'conversation', new UserMessage(AT, '  printf "**literal**"\n', undefined, { contentMode: 'literal' })),
      entry(2, 'conversation', new CommandOutputMessage(AT, 'command', 'stdout', 'plain', '<garcon-get-chat-id />', { executorId: 'local', projectPath: '/synthetic' })),
      entry(3, 'conversation', new CommandOutputMessage(AT, 'command', 'stderr', 'plain', 'diagnostic', { executorId: 'local', projectPath: '/synthetic' })),
      entry(4, 'conversation', new CommandResultMessage(AT, 'command', {
        outcome: 'failed', exitCode: 7, signal: null, capture: 'complete', cwd: { kind: 'reported', path: '/synthetic' },
      })),
    ]));
    expect(document).toContain('  printf "**literal**"\n');
    expect(document).toContain('```text\n<garcon-get-chat-id />\n```');
    expect(document).toContain('diagnostic');
    expect(document).toContain('Exit 7');
  });

  it('labels styleless collapsible CLI user messages without inventing a style', () => {
    const document = renderTranscriptExportMarkdown(model([
      entry(1, 'conversation', new UserMessage(
        AT,
        'Collapsed body',
        undefined,
        undefined,
        { origin: 'cli', disclosure: 'collapsed' },
      )),
    ]));

    expect(document).toContain('## [1] User — CLI\n');
    expect(document).not.toContain('CLI undefined');
  });

  it('renders compact metadata, original ordinals, filtering disclosure, and conversation text', () => {
    const document = renderTranscriptExportMarkdown(model([
      entry(2, 'conversation', new UserMessage(
        AT,
        'Prompt with data:text/plain,authored',
        undefined,
        { clientMessageId: 'private-message-id' },
        { origin: 'cli', style: 'notice', title: 'Presentation only' },
      )),
      entry(7, 'conversation', new AssistantMessage(AT, 'Answer')),
      entry(9, 'diagnostics', new CliRowMessage(
        AT,
        '**Styled operator note**',
        {
          style: 'custom',
          customStyle: { lightAccent: '#123456', darkAccent: '#abcdef' },
        },
        'markdown',
        'Automation checkpoint',
      )),
    ], {
      omitted: [{ category: 'tool-calls', count: 2 }],
    }));

    expect(document).toContain('# Transcript export — Export fixture');
    expect(document).toContain('Chat `1787505989127000` · Agent `codex` · Model `gpt-test`');
    expect(document).toContain('> Omitted: tool-calls 2');
    expect(document).toContain('## [2] User — CLI notice: Presentation only\n');
    expect(document).toContain('Prompt with data:text/plain,authored');
    expect(document).toContain('## [7] Assistant\n');
    expect(document).toContain('## [9] CLI row — CLI custom: Automation checkpoint\n');
    expect(document).toContain('**Styled operator note**');
    expect(document).toContain('- format: `markdown`');
    expect(document).not.toContain('lightAccent');
    expect(document).not.toContain('disclosure');
    expect(document).not.toContain(' — conversation — ');
    expect(document).not.toContain(AT);
    expect(document).not.toContain('private-message-id');
    expect(document.endsWith('\n')).toBe(true);
    expect(document.endsWith('\n\n')).toBe(false);
  });

  it('uses a fence longer than every backtick run in structured values', () => {
    const document = renderTranscriptExportMarkdown(model([
      entry(3, 'tool-results', new ToolResultMessage(AT, 'tool-1', {
        output: 'before\n````\nafter',
      }, false)),
    ]));

    expect(document).toContain('- tool id: `tool-1`');
    expect(document).toContain('`````json\n{"output":"before\\n````\\nafter"}\n`````');
  });

  it('keeps consecutive scalar fields compact and omits an unspecified model', () => {
    const document = renderTranscriptExportMarkdown(model([{
      kind: 'run-ended',
      ordinal: 4,
      category: 'diagnostics',
      at: AT,
      outcome: 'finished',
      origin: 'provider',
    }], {
      chat: {
        id: '1787505989127000',
        title: 'Export fixture',
        agentId: 'codex',
        model: null,
      },
    }));

    expect(document).toContain('Chat `1787505989127000` · Agent `codex`\n');
    expect(document).not.toContain('Model');
    expect(document).toContain('## [4] Run ended\n\n- outcome: `finished`\n- origin: `provider`');
  });

  it('omits image bodies and redacts data URLs only inside structured values', () => {
    const document = renderTranscriptExportMarkdown(model([
      entry(1, 'conversation', new UserMessage(
        AT,
        'The authored text data:image/png;base64,keep is retained.',
        [{ name: 'capture.png', mimeType: 'image/png', data: 'data:image/png;base64,secret' }],
      )),
      entry(
        2,
        'tool-calls',
        new BashToolUseMessage(AT, 'tool-1', 'echo "data:text/plain,embedded-secret"'),
      ),
    ]));

    expect(document).toContain('The authored text data:image/png;base64,keep is retained.');
    expect(document).toContain('[data URL omitted from export]');
    expect(document).toContain('capture.png (image/png, 28 encoded bytes) [body omitted from export]');
    expect(document).not.toContain('data:image/png;base64,secret');
    expect(document).not.toContain('data:text/plain,embedded-secret');
  });

  it('preserves structured data syntax that is not a data URL', () => {
    const yaml = [
      'apiVersion: v1',
      'metadata:',
      '  name: fixture',
      'data:',
      '  key: value',
      'script: |',
      '  const record = { data: value };',
    ].join('\n');
    const document = renderTranscriptExportMarkdown(model([
      entry(2, 'tool-calls', new BashToolUseMessage(AT, 'tool-1', yaml)),
    ]));

    expect(document).toContain(yaml);
    expect(document).not.toContain('[data URL omitted from export]');
  });

  it('redacts data URLs at the start of diff lines', () => {
    const diff = [
      '@@ -1 +1 @@',
      '-data:image/png;base64,removed-secret',
      '+data:image/png;base64,added-secret',
    ].join('\n');
    const document = renderTranscriptExportMarkdown(model([
      entry(2, 'tool-calls', new BashToolUseMessage(AT, 'tool-1', diff)),
    ]));

    expect(document.match(/\[data URL omitted from export\]/g)).toHaveLength(2);
    expect(document).not.toContain('removed-secret');
    expect(document).not.toContain('added-secret');
  });

  it('omits structured base64 image blocks from tool results', () => {
    const document = renderTranscriptExportMarkdown(model([
      entry(3, 'tool-results', new ToolResultMessage(AT, 'tool-1', {
        items: [{
          type: 'image',
          source: {
            type: 'base64',
            media_type: 'image/png',
            data: 'structured-base64-secret',
          },
        }],
      }, false)),
    ]));

    expect(document).toContain('[image body omitted from export]');
    expect(document).not.toContain('structured-base64-secret');
  });

  it('renders preamble selection changes with titles and None applicable', () => {
    const document = renderTranscriptExportMarkdown(model([
      entry(6, 'diagnostics', new TranscriptNoticeMessage(AT, 'Preambles updated', {
        type: 'preamble-selection-changed',
        preambles: [
          { id: '3502b645-222b-49d2-ac39-1c91f9fb1174', title: 'Repository conventions' },
        ],
      })),
      entry(7, 'diagnostics', new TranscriptNoticeMessage(AT, 'Preambles updated', {
        type: 'preamble-selection-changed',
        preambles: [],
      })),
    ]));

    expect(document).toContain('## [6] Preambles updated');
    expect(document).toContain('Preambles updated: Repository conventions');
    expect(document).toContain('## [7] Preambles updated');
    expect(document).toContain('Preambles updated: None applicable');
    expect(document).not.toContain('private body sentinel');
  });

  it('renders preamble applications by title without exposing ids or private data', () => {
    const document = renderTranscriptExportMarkdown(model([
      entry(5, 'diagnostics', new TranscriptNoticeMessage(AT, 'Preambles applied', {
        type: 'preamble-application',
        preambles: [
          { id: '3502b645-222b-49d2-ac39-1c91f9fb1174', title: 'Repository conventions' },
          { id: '80becfa6-c9c7-4b31-9190-fd23c0bedf9c', title: 'Security constraints' },
        ],
      })),
    ]));

    expect(document).toContain('## [5] Preambles applied');
    expect(document).toContain('Preambles applied: Repository conventions; Security constraints');
    expect(document).not.toContain('3502b645-222b-49d2-ac39-1c91f9fb1174');
    expect(document).not.toContain('private body sentinel');
    expect(document).not.toContain('/private/project/path');
  });
});

function entry(ordinal, category, message) {
  return { kind: 'message', ordinal, category, message: { ...message } };
}

function model(entries, overrides = {}) {
  return {
    chat: {
      id: '1787505989127000',
      title: 'Export fixture',
      agentId: 'codex',
      model: 'gpt-test',
    },
    omitted: [],
    entries,
    ...overrides,
  };
}
