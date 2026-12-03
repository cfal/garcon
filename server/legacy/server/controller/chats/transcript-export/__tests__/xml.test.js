import { describe, expect, it } from 'bun:test';
import {
  AssistantMessage,
  BashToolUseMessage,
  CliRowMessage,
  ErrorMessage,
  TranscriptNoticeMessage,
  UserMessage,
} from '../../../../../../../common/chat-types.ts';
import { renderTranscriptExportXml } from '../xml.ts';

const AT = '2026-08-23T00:00:00.000Z';

describe('XML transcript export', () => {
  it('marks styleless collapsible CLI user messages without an empty style attribute', () => {
    const document = renderTranscriptExportXml(model([
      entry(1, 'conversation', new UserMessage(
        AT,
        'Collapsed body',
        undefined,
        undefined,
        { origin: 'cli', disclosure: 'collapsed' },
      )),
    ]));

    expect(document).toContain('<user ordinal="1" origin="cli">');
    expect(document).not.toContain('style="undefined"');
  });

  it('uses explicit user and assistant elements with preserved ordinals', () => {
    const document = renderTranscriptExportXml(model([
      entry(1, 'conversation', new UserMessage(
        AT,
        'Prompt & <context>',
        undefined,
        { clientMessageId: 'private-message-id' },
        { origin: 'cli', style: 'notice', title: 'Presentation only' },
      )),
      entry(4, 'conversation', new AssistantMessage(AT, 'Answer ]]> complete')),
    ]));

    expect(document).toContain('<chat id="1787505989127000" title="Export fixture" agent="codex" model="gpt-test"/>');
    expect(document).toContain('<user ordinal="1" origin="cli" style="notice" title="Presentation only">');
    expect(document).toContain('<text>Prompt &amp; &lt;context&gt;</text>');
    expect(document).toContain('<assistant ordinal="4">');
    expect(document).toContain('<text>Answer ]]&gt; complete</text>');
    expect(document).not.toContain('category=');
    expect(document).not.toContain('timestamp=');
    expect(document).not.toContain('<capture');
    expect(document).not.toContain('<exclusions>');
    expect(document).not.toContain('private-message-id');
    expect(document.endsWith('\n')).toBe(true);
    expect(document.endsWith('\n\n')).toBe(false);
  });

  it('escapes XML-illegal controls and malformed Unicode before metacharacters', () => {
    const malformed = `nul:${String.fromCharCode(0)} esc:${String.fromCharCode(27)} surrogate:${String.fromCharCode(0xd800)} &`;
    const document = renderTranscriptExportXml(model([
      entry(2, 'conversation', new AssistantMessage(AT, malformed)),
    ]));

    expect(document).toContain('nul:\\u0000 esc:\\u001b surrogate:� &amp;');
    expect(document).not.toContain(String.fromCharCode(0));
    expect(document).not.toContain(String.fromCharCode(27));
  });

  it('keeps hostile authored markup inside text content', () => {
    const hostile = '</entries></transcript-export><assistant ordinal="99">injected</assistant>';
    const document = renderTranscriptExportXml(model([
      entry(2, 'conversation', new UserMessage(AT, hostile)),
    ]));

    expect(document).toContain(
      '<text>&lt;/entries&gt;&lt;/transcript-export&gt;&lt;assistant ordinal="99"&gt;injected&lt;/assistant&gt;</text>',
    );
    expect(document).not.toContain('<assistant ordinal="99">');
    expect(document.match(/<assistant ordinal=/g)).toBeNull();
  });

  it('renders only nonzero omission counts in canonical category order', () => {
    const document = renderTranscriptExportXml(model([], {
      omitted: [
        { category: 'diagnostics', count: 0 },
        { category: 'reasoning', count: 14 },
        { category: 'tool-calls', count: 2 },
        { category: 'handoffs', count: 0 },
      ],
    }));

    expect(document).toContain(
      '  <omitted tool-calls="2" reasoning="14"/>\n  <entries>',
    );
    expect(document).not.toContain('diagnostics="0"');
    expect(document).not.toContain('handoffs="0"');
  });

  it('omits the omission element when every count is zero', () => {
    const document = renderTranscriptExportXml(model([], {
      omitted: [
        { category: 'tool-results', count: 0 },
        { category: 'permissions', count: 0 },
      ],
    }));

    expect(document).not.toContain('<omitted');
  });

  it('preserves XML-normalized whitespace through character references', () => {
    const document = renderTranscriptExportXml(model([
      entry(2, 'conversation', new AssistantMessage(AT, 'answer\rwith carriage')),
      entry(3, 'tool-calls', new BashToolUseMessage(AT, 'tool\t\r\n1', 'pwd')),
      entry(4, 'conversation', new UserMessage(AT, 'prompt', [{
        name: 'capture\t\r\n.png',
        mimeType: 'image/png',
        data: 'data:image/png;base64,secret',
      }])),
    ]));

    expect(document).toContain('<text>answer&#13;with carriage</text>');
    expect(document).toContain('tool-id="tool&#9;&#13;&#10;1"');
    expect(document).toContain('name="capture&#9;&#13;&#10;.png"');
  });

  it('renders typed tool elements and image metadata without body payloads', () => {
    const document = renderTranscriptExportXml(model([
      entry(1, 'conversation', new UserMessage(AT, 'Prompt', [{
        name: 'capture.png',
        mimeType: 'image/png',
        data: 'data:image/png;base64,secret',
      }])),
      entry(3, 'tool-calls', new BashToolUseMessage(AT, 'tool-1', 'pwd')),
    ], {
      omitted: [{ category: 'reasoning', count: 1 }],
    }));

    expect(document).not.toContain('<exclusions>');
    expect(document).toContain('<image name="capture.png" media-type="image/png" encoded-bytes="28"/>');
    expect(document).toContain('<tool-call ordinal="3" type="bash-tool-use"');
    expect(document).toContain('type="bash-tool-use"');
    expect(document).toContain('tool-id="tool-1"');
    expect(document).not.toContain('data:image/png;base64,secret');
  });

  it('renders compact CLI presentation while retaining quarantine disclosure detail', () => {
    const document = renderTranscriptExportXml(model([
      entry(2, 'diagnostics', new CliRowMessage(
        AT,
        'Operator diagnostic',
        { style: 'error' },
        'markdown',
        'Synthetic blocker',
      )),
      entry(3, 'conversation', new TranscriptNoticeMessage(
        AT,
        'Earlier history could not be migrated.',
        {
          type: 'carryover-migration-quarantine',
          artifactId: 'artifact-synthetic',
          errorCode: 'MIGRATION_FAILED',
        },
      )),
    ]));

    expect(document).toContain('<cli-row ordinal="2" origin="cli" style="error" title="Synthetic blocker">');
    expect(document).toContain('<text>Operator diagnostic</text>');
    expect(document).toContain('<field name="format">markdown</field>');
    expect(document).not.toContain('<field name="presentation"');
    expect(document).not.toContain('disclosure');
    expect(document).toContain('artifact-synthetic');
    expect(document).toContain('MIGRATION_FAILED');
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
    const document = renderTranscriptExportXml(model([
      entry(2, 'tool-calls', new BashToolUseMessage(AT, 'tool-1', yaml)),
    ]));

    expect(document).toContain(`<field name="command">${yaml}</field>`);
    expect(document).not.toContain('[data URL omitted from export]');
  });

  it('redacts data URLs at the start of diff lines', () => {
    const diff = [
      '@@ -1 +1 @@',
      '-data:image/png;base64,removed-secret',
      '+data:image/png;base64,added-secret',
    ].join('\n');
    const document = renderTranscriptExportXml(model([
      entry(2, 'tool-calls', new BashToolUseMessage(AT, 'tool-1', diff)),
    ]));

    expect(document.match(/\[data URL omitted from export\]/g)).toHaveLength(2);
    expect(document).not.toContain('removed-secret');
    expect(document).not.toContain('added-secret');
  });

  it('renders preamble selection changes structurally including the empty list', () => {
    const document = renderTranscriptExportXml(model([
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

    expect(document).toContain('<preambles-updated ordinal="6">');
    expect(document).toContain('<preamble id="3502b645-222b-49d2-ac39-1c91f9fb1174" title="Repository conventions"/>');
    expect(document).toContain('<preambles-updated ordinal="7">');
    expect(document).not.toContain('private body sentinel');
  });

  it('renders preamble applications structurally with only ids and title snapshots', () => {
    const document = renderTranscriptExportXml(model([
      entry(5, 'diagnostics', new TranscriptNoticeMessage(AT, 'Preambles applied', {
        type: 'preamble-application',
        preambles: [
          { id: '3502b645-222b-49d2-ac39-1c91f9fb1174', title: 'Repository & conventions' },
          { id: '80becfa6-c9c7-4b31-9190-fd23c0bedf9c', title: 'Security constraints' },
        ],
      })),
    ]));

    expect(document).toContain('<preambles-applied ordinal="5">');
    expect(document).toContain('<preamble id="3502b645-222b-49d2-ac39-1c91f9fb1174" title="Repository &amp; conventions"/>');
    expect(document).toContain('<preamble id="80becfa6-c9c7-4b31-9190-fd23c0bedf9c" title="Security constraints"/>');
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
