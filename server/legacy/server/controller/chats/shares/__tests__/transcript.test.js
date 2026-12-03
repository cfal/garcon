import { describe, expect, it } from 'bun:test';
import {
  BashToolUseMessage,
  CliRowMessage,
  ErrorMessage,
  PermissionRequestMessage,
  TranscriptNoticeMessage,
  UserMessage,
} from '../../../../../../../common/chat-types.ts';
import { renderSharedChatText } from '../transcript.ts';

const AT = '2026-08-18T12:00:00.000Z';

describe('shared transcript chat rows', () => {
  it('preserves whitespace in literal source', () => {
    const source = '  printf text\n ';
    const rendered = renderSharedChatText({
      shareToken: 'synthetic-share', chatId: 'synthetic-chat', title: 'Literal source',
      agentId: 'shell', model: 'sh', projectPath: '/workspace', sharedAt: AT,
      messages: [new UserMessage(AT, source, undefined, { contentMode: 'literal' })],
    });
    expect(rendered).toContain(`[User] ${AT}\n${source}`);
  });
  it.each([undefined, 'Review the removal target.\nThe target is ambiguous.'])(
    'preserves optional permission reasons in shared text: %s',
    (reason) => {
      const rendered = renderSharedChatText({
        shareToken: 'synthetic-share-token',
        chatId: 'synthetic-chat',
        title: 'Synthetic permission',
        agentId: 'synthetic-agent',
        model: 'synthetic-model',
        projectPath: '/synthetic/workspace',
        sharedAt: AT,
        messages: [new PermissionRequestMessage(
          AT,
          'synthetic-permission',
          new BashToolUseMessage(AT, 'synthetic-tool', 'rmdir "$TARGET"'),
          reason,
        )],
      });

      expect(rendered).toContain(`[Permission Request] ${AT}\nRequested access for tool call.\nrmdir "$TARGET"`);
      if (reason) {
        expect(rendered).toContain(`Agent's reason: ${reason}`);
      } else {
        expect(rendered).not.toContain("Agent's reason:");
      }
    },
  );

  it('[TLV5-CHAT-ROW.07-SHARE-UNIT-01] formats notice and error rows without losing content', () => {
    const rendered = renderSharedChatText({
      shareToken: 'synthetic-share-token',
      chatId: 'synthetic-chat',
      title: 'Synthetic chat rows',
      agentId: 'direct-openai-compatible',
      model: 'synthetic-model',
      projectPath: '/synthetic/workspace',
      sharedAt: AT,
      messages: [
        new CliRowMessage(
          AT,
          'Shared information.',
          { style: 'info' },
          'markdown',
          'Consultation status',
        ),
        new CliRowMessage(
          AT,
          'Shared notice.\nSecond line.',
          { style: 'notice' },
          'plain',
          'Deployment',
        ),
        new CliRowMessage(AT, 'Shared error.', { style: 'error' }, 'plain'),
        new CliRowMessage(
          AT,
          '**Shared custom.**',
          {
            style: 'custom',
            customStyle: { lightAccent: '#7c3aed', darkAccent: '#c4b5fd' },
          },
          'markdown',
          'Custom deployment',
        ),
        new CliRowMessage(AT, 'Additional shared notice.', { style: 'notice' }, 'plain'),
        new CliRowMessage(AT, 'Additional shared error.', { style: 'error' }, 'plain'),
        new TranscriptNoticeMessage(AT, 'Internal notice.'),
        new ErrorMessage(AT, 'Provider error.'),
      ],
    });

    expect(rendered).toContain(`[CLI Info — Consultation status] ${AT}\nShared information.`);
    expect(rendered).toContain(`[CLI Notice — Deployment] ${AT}\nShared notice.\nSecond line.`);
    expect(rendered).toContain(`[CLI Error] ${AT}\nShared error.`);
    expect(rendered).toContain(`[CLI Custom — Custom deployment] ${AT}\n**Shared custom.**`);
    expect(rendered).toContain(`[CLI Notice] ${AT}\nAdditional shared notice.`);
    expect(rendered).toContain(`[CLI Error] ${AT}\nAdditional shared error.`);
    expect(rendered).toContain(`[Notice] ${AT}\nInternal notice.`);
    expect(rendered).toContain(`[Error] ${AT}\nProvider error.`);
  });

  it('distinguishes presented user messages from presentation-only CLI rows', () => {
    const rendered = renderSharedChatText({
      shareToken: 'synthetic-share-token',
      chatId: 'synthetic-chat',
      title: 'Presented users',
      agentId: 'codex',
      model: 'gpt',
      projectPath: '/synthetic/workspace',
      sharedAt: AT,
      messages: [
        new UserMessage(AT, 'Context', undefined, undefined, {
          origin: 'cli', style: 'info', title: 'Consultation status',
        }),
        new UserMessage(AT, 'Body', undefined, undefined, {
          origin: 'cli', style: 'notice', title: 'Operator context',
        }),
        new UserMessage(AT, 'Stop', undefined, undefined, {
          origin: 'cli', style: 'error',
        }),
        new UserMessage(AT, 'Collapsed body', undefined, undefined, {
          origin: 'cli', disclosure: 'collapsed',
        }),
      ],
    });

    expect(rendered).toContain(`[User (CLI Info) — Consultation status] ${AT}\nContext`);
    expect(rendered).toContain(`[User (CLI Notice) — Operator context] ${AT}\nBody`);
    expect(rendered).toContain(`[User (CLI Error)] ${AT}\nStop`);
    expect(rendered).toContain(`[User (CLI)] ${AT}\nCollapsed body`);
    expect(rendered).not.toContain('CLI Undefined');
  });

  it('formats preamble selection changes from title snapshots including None applicable', () => {
    const updated = new TranscriptNoticeMessage(AT, 'Preambles updated', {
      type: 'preamble-selection-changed',
      preambles: [
        { id: '3502b645-222b-49d2-ac39-1c91f9fb1174', title: 'Repository conventions' },
      ],
    });
    const empty = new TranscriptNoticeMessage(AT, 'Preambles updated', {
      type: 'preamble-selection-changed',
      preambles: [],
    });
    const rendered = renderSharedChatText({
      shareToken: 'synthetic-share-token',
      chatId: 'synthetic-chat',
      title: 'Synthetic selection change',
      agentId: 'codex',
      model: 'synthetic-model',
      projectPath: '/synthetic/workspace',
      sharedAt: AT,
      messages: [updated, empty],
    });

    expect(rendered).toContain('Preambles updated: Repository conventions');
    expect(rendered).toContain('Preambles updated: None applicable');
    expect(JSON.stringify(rendered)).not.toContain('clientMessageId');
    expect(JSON.stringify(rendered)).not.toContain('fingerprint');
  });

  it('formats preamble applications from title snapshots without private catalog data', () => {
    const notice = new TranscriptNoticeMessage(AT, 'Preambles applied', {
      type: 'preamble-application',
      preambles: [
        { id: '3502b645-222b-49d2-ac39-1c91f9fb1174', title: 'Repository conventions' },
        { id: '80becfa6-c9c7-4b31-9190-fd23c0bedf9c', title: 'Security constraints' },
      ],
    });
    const rendered = renderSharedChatText({
      shareToken: 'synthetic-share-token',
      chatId: 'synthetic-chat',
      title: 'Synthetic preambles',
      agentId: 'codex',
      model: 'synthetic-model',
      projectPath: '/synthetic/workspace',
      sharedAt: AT,
      messages: [notice],
    });

    expect(rendered).toContain(
      `[Notice] ${AT}\nPreambles applied: Repository conventions; Security constraints`,
    );
    expect(JSON.stringify(notice)).toContain('3502b645-222b-49d2-ac39-1c91f9fb1174');
    expect(JSON.stringify(notice)).not.toContain('private body sentinel');
    expect(JSON.stringify(notice)).not.toContain('/private/project/path');
  });
});
