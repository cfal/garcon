import { describe, expect, it } from 'bun:test';
import { AssistantMessage, AssistantProgressMessage, BashToolUseMessage, ErrorMessage, GarconScriptToolUseMessage, ThinkingMessage, GarconScriptUpdateMessage, ToolResultMessage, TranscriptNoticeMessage, UserMessage, parseChatMessage, parseChatMessages } from '../chat-types.js';
import { parseTranscriptMessage } from '../chat-view.js';
import { parseTranscriptNoticeDetail } from '../transcript-notice-details.js';
import { parseServerWsMessage } from '../ws-events.js';
import { parseGarconScriptResultContent } from '../tool-result-message.js';
import { parseUserMessagePresentation, userMessageBody } from '../user-message-presentation.js';

const timestamp = '2026-01-01T00:00:00.000Z';
const invalid = [null, undefined, false, 42, 'message', [], {},
  ...['constructor', 'toString', '__proto__', 'hasOwnProperty', 'unknown-type'].map(type => ({ type, timestamp }))];

it('rejects nonrecords, unknown types, and inherited parser names', () => {
  for (const message of invalid) expect(parseChatMessage(message)).toBeNull();
});

it('drops invalid entries without losing valid messages in mixed arrays', () => {
  const assistant = new AssistantMessage(timestamp, 'Synthetic reply');
  const tool = new BashToolUseMessage(timestamp, 'tool-1', 'pwd');
  expect(parseChatMessages([...invalid, assistant, null, tool])).toEqual([assistant, tool]);
  expect(parseChatMessages(null)).toEqual([]);
});

it('keeps an unsupported-message placeholder at the original browser ordinal', () => {
  for (const message of invalid) {
    expect(parseTranscriptMessage({ ordinal: 7, message })).toMatchObject({
      ordinal: 7,
      message: { type: 'error', content: 'This message type is not supported by this app version. Reload to update.' },
    });
  }
});

describe('unsupported chat message types', () => {
  it.each(['__proto__', 'constructor', 'toString', 'valueOf', 'hasOwnProperty'])(
    'rejects inherited parser key %s and preserves the transcript fallback',
    (type) => {
      const message = { type, timestamp, content: 'Synthetic unsupported message' };
      expect(parseChatMessage(message)).toBeNull();
      const fallback = parseTranscriptMessage({ ordinal: 2, message });
      expect(fallback.ordinal).toBe(2);
      expect(fallback.message).toBeInstanceOf(ErrorMessage);
      expect(fallback.message.timestamp).toBe(timestamp);
      expect(fallback.message.content).toContain('not supported');

      const first = new AssistantMessage(timestamp, 'Synthetic first message');
      const last = new AssistantMessage(timestamp, 'Synthetic last message');
      const batch = parseServerWsMessage({
        type: 'chat-messages',
        chatId: '1700000000000001',
        transcriptViewId: 'synthetic-view',
        firstOrdinal: 1,
        lastOrdinal: 3,
        resendCandidates: [],
        messages: [
          { ordinal: 1, message: first },
          { ordinal: 2, message },
          { ordinal: 3, message: last },
        ],
      });
      expect(batch.messages).toEqual([
        { ordinal: 1, message: first },
        fallback,
        { ordinal: 3, message: last },
      ]);
    },
  );
});

describe('Garcon Script message contracts', () => {
  const view = '3502b645-222b-49d2-ac39-1c91f9fb1174';
  const toolId = `garcon-script:${view}`;

  it('round-trips script tool use source variants and rejects malformed sources', () => {
    for (const source of [
      { code: 'return 1\n' },
      { unavailable: 'redacted' },
      { unavailable: 'unavailable' },
      { unavailable: 'rejected' },
      { unavailable: 'rejected', code: 'MIXED_SCRIPT_COMMANDS' },
    ]) {
      for (const kind of ['ordinary', 'signal']) {
        const message = new GarconScriptToolUseMessage(timestamp, toolId, source, kind);
        expect(parseChatMessage(JSON.parse(JSON.stringify(message)))).toEqual(message);
      }
    }
    for (const source of [
      null, {}, { code: 1 }, { code: 'x', extra: true },
      { unavailable: 'redacted', code: 'INVALID_SCRIPT_FRAME' },
      { unavailable: 'rejected', code: 'NOT_A_FRAME_CODE' },
      { unavailable: 'rejected', code: null },
      { unavailable: 'rejected', extra: true },
      { unavailable: 'other' },
    ]) {
      expect(parseChatMessage({ type: 'garcon-script-tool-use', timestamp, toolId, source, kind: 'ordinary' })).toBeNull();
    }
    expect(parseChatMessage({
      type: 'garcon-script-tool-use', timestamp, toolId: 'other', source: { code: 'x' }, kind: 'ordinary',
    })).toBeNull();
    expect(parseChatMessage({
      type: 'garcon-script-tool-use', timestamp, toolId, source: { code: 'x' }, kind: 'other',
    })).toBeNull();
  });

  it('round-trips script updates and rejects malformed counts, enums, and extra fields', () => {
    const message = new GarconScriptUpdateMessage(timestamp, toolId, 'child:1', 'child', 'unknown', 2,
      view, 4, 'CHILD_RESULT_UNAVAILABLE');
    const wire = JSON.parse(JSON.stringify(message));
    expect(parseChatMessage(wire)).toEqual(message);
    const ok = new GarconScriptUpdateMessage(timestamp, toolId, 'watch:0', 'watch', 'ok', 0, view, 4);
    expect(parseChatMessage(JSON.parse(JSON.stringify(ok)))).toEqual(ok);
    for (const invalid of [
      { ...wire, count: -1 }, { ...wire, count: 1.5 }, { ...wire, kind: 'parent' },
      { ...wire, status: 'done' }, { ...wire, requestOrdinal: 0 }, { ...wire, requestViewId: 'view' },
      { ...wire, updateId: 'bad id' }, { ...wire, timestamp: 1 }, { ...wire, toolId: null },
      { ...wire, extra: true }, { ...ok, code: 'SYNTAX' }, { ...wire, code: null },
    ]) {
      expect(parseChatMessage(invalid)).toBeNull();
    }
  });

  it('validates reserved script result content strictly through tool results', () => {
    const content = {
      type: 'garcon-script-result', requestViewId: view, requestOrdinal: 4,
      status: 'error', returnKind: 'silent', effectCount: 2, code: 'SYNTAX', line: 3,
      denialCause: 'executor-limit', executorId: 'local',
    };
    expect(parseGarconScriptResultContent(content)).toEqual(content);
    const detailed = { ...content, effectCount: 1, message: 'Private error',
      effects: [{ kind: 'workspace', operation: 'add_row', callIndex: 0, status: 'accepted' }] };
    expect(parseGarconScriptResultContent(detailed)).toEqual(detailed);
    for (const invalid of [{ ...detailed, effectCount: 2 }, { ...detailed, effects: [{}] }]) {
      const expected = { ...invalid };
      delete expected.effects;
      expect(parseGarconScriptResultContent(invalid)).toEqual(expected);
    }
    for (const invalid of [{ ...detailed, message: 'é'.repeat(513) }, { ...detailed, status: 'ok', message: 'bad' }]) {
      expect(parseGarconScriptResultContent(invalid)).toBeNull();
    }
    const message = new ToolResultMessage(timestamp, toolId, content, true);
    expect(parseChatMessage(JSON.parse(JSON.stringify(message)))).toEqual(message);
    const unknown = { ...content, status: 'unknown', denialCause: undefined };
    delete unknown.denialCause;
    expect(parseGarconScriptResultContent(unknown)).toEqual(unknown);
    const okContent = {
      type: 'garcon-script-result', requestViewId: view, requestOrdinal: 4,
      status: 'ok', returnKind: 'value', effectCount: 0,
    };
    expect(parseGarconScriptResultContent(okContent)).toEqual(okContent);
    expect(parseChatMessage({
      type: 'tool-result', timestamp, toolId, isError: false, content: okContent,
    })).toEqual(new ToolResultMessage(timestamp, toolId, okContent, false));
    for (const invalid of [
      { ...okContent, requestOrdinal: 0 }, { ...okContent, effectCount: -1 },
      { ...okContent, status: 'accepted' }, { ...okContent, returnKind: 'silent2' },
      { ...okContent, code: 'SYNTAX' }, { ...okContent, denialCause: 'rule' },
      { ...okContent, denialCause: 'other' }, { ...okContent, extra: true },
      { ...okContent, executorId: null }, { ...content, code: 'bad code' },
      { ...content, line: 0 }, { ...okContent, denialCause: 'workspace-disabled' },
    ]) {
      expect(parseGarconScriptResultContent(invalid)).toBeNull();
    }
    expect(parseChatMessage({
      type: 'tool-result', timestamp, toolId, isError: false, content,
    })).toBeNull();
    expect(parseChatMessage({
      type: 'tool-result', timestamp, toolId, isError: true, content: okContent,
    })).toBeNull();
    expect(parseChatMessage({
      type: 'tool-result', timestamp, toolId, isError: true, content: { type: 'garcon-script-result' },
    })).toBeNull();
    const historical = { ...okContent, returnKind: 'historical' };
    expect(parseGarconScriptResultContent(historical)).toEqual(historical);
    expect(parseChatMessage({
      type: 'tool-result', timestamp, toolId, isError: false, content: historical,
    })).toEqual(new ToolResultMessage(timestamp, toolId, historical, false));
    for (const invalidToolId of ['ordinary-tool', 'garcon-script:', 'garcon-script:bad id']) {
      expect(parseChatMessage({
        type: 'tool-result', timestamp, toolId: invalidToolId, content: okContent, isError: false,
      })).toBeNull();
    }
    for (const isError of [true, 'false', 'true', 0, 1, null, undefined]) {
      expect(parseChatMessage({
        type: 'tool-result', timestamp, toolId, content: okContent, ...(isError === undefined ? {} : { isError }),
      })).toBeNull();
    }
    for (const isError of [false, 'true', 0, 1, null, undefined]) {
      expect(parseChatMessage({
        type: 'tool-result', timestamp, toolId, content, ...(isError === undefined ? {} : { isError }),
      })).toBeNull();
    }
  });

  it('keeps a workflow report linked to exactly one run', () => {
    const report = { type: 'inter-agent-message-received', fromChatId: null, fromRunId: '1787974832309199' };
    expect(parseTranscriptNoticeDetail(report)).toEqual(report);
    expect(parseTranscriptNoticeDetail({ ...report, fromRunId: 'invalid' })).toBeNull();
    expect(parseTranscriptNoticeDetail({ ...report, fromChatId: report.fromRunId })).toBeNull();
  });

  it('drops removed public script outcome notice details', () => {
    const detail = {
      type: 'script-outcome', requestViewId: view, requestOrdinal: 4, status: 'error',
      code: 'SYNTAX', line: 3, effectCount: 0,
    };
    expect(parseTranscriptNoticeDetail(detail)).toBeNull();
    expect(parseChatMessage({
      type: 'transcript-notice', timestamp, content: 'Script failed', detail,
    })).toEqual(new TranscriptNoticeMessage(timestamp, 'Script failed'));
  });
});

describe('reply-parent user presentation', () => {
  it('shows only the body of old and enveloped replies, including replies with hidden fields', () => {
    const id = '1787974832309199';
    const body = 'First line\nSecond line):\n';
    const shown = (content, replyFrom) => userMessageBody({ content, presentation: { origin: 'cli', replyFrom } });
    expect(shown(`Reply from child chat ${id}:\n${body}`, id)).toBe(body);
    for (const from of ['', ` from="${id}"`]) {
      for (const name of ['', ' name="One ): &quot;two&quot;"']) {
        const content = `<garcon-message${from}${name}>\n${body}\n</garcon-message>`;
        expect(shown(content, id)).toBe(body);
        if (from) expect(shown(content, '1787974832309200')).toBe(content);
      }
    }
    const broken = '<garcon-message name="first\nsecond">\nBody\n</garcon-message>';
    expect(shown(broken, id)).toBe(broken);
  });

  it('accepts replyFrom in stored user rows and refuses it from external presentation', () => {
    const fromChatId = '1787974832309199';
    const presentation = { origin: 'cli', replyFrom: fromChatId };
    const content = `Reply from child chat ${fromChatId}:\nSynthetic findings`;
    expect(() => parseUserMessagePresentation(presentation)).toThrow('unsupported field: replyFrom');
    expect(parseChatMessage({
      type: 'user-message', timestamp, content, presentation,
    })).toEqual(new UserMessage(timestamp, content, undefined, undefined, presentation));
  });
});

describe('assistant-progress chat messages', () => {
  it('parses assistant-progress with only timestamp, content and type', () => {
    const parsed = parseChatMessage({
      type: 'assistant-progress',
      timestamp,
      content: 'Checking **configuration** before running tests.',
      questions: [{ id: 'q1', prompt: 'Ignore me', options: [] }],
      metadata: { turnId: 'turn-1' },
    });
    expect(parsed).toBeInstanceOf(AssistantProgressMessage);
    expect(parsed).not.toBeInstanceOf(AssistantMessage);
    expect(parsed).not.toBeInstanceOf(ThinkingMessage);
    expect(parsed).toEqual(new AssistantProgressMessage(timestamp, 'Checking **configuration** before running tests.'));
    expect(parsed.questions).toBeUndefined();
    expect(Object.keys(JSON.parse(JSON.stringify(parsed)))).toEqual(['timestamp', 'content', 'type']);
    expect(JSON.parse(JSON.stringify(parsed))).toEqual({
      timestamp,
      content: 'Checking **configuration** before running tests.',
      type: 'assistant-progress',
    });
  });

  it('coerces non-string fields like other text rows', () => {
    expect(parseChatMessage({ type: 'assistant-progress', content: 42 })).toEqual(
      new AssistantProgressMessage('', ''),
    );
  });

  it('survives transcript paging and WebSocket parsing without becoming unsupported errors', () => {
    const wire = {
      type: 'assistant-progress',
      timestamp,
      content: 'Progress update before a tool call',
    };
    const paged = parseTranscriptMessage({ ordinal: 3, message: wire });
    expect(paged).toEqual({ ordinal: 3, message: new AssistantProgressMessage(timestamp, wire.content) });
    const event = parseServerWsMessage({
      type: 'chat-messages',
      chatId: '1700000000000001',
      transcriptViewId: 'synthetic-view',
      firstOrdinal: 3,
      lastOrdinal: 3,
      resendCandidates: [],
      messages: [{ ordinal: 3, message: wire }],
    });
    expect(event).not.toBeNull();
    expect(event.type).toBe('chat-messages');
    expect(event.messages[0].message).toBeInstanceOf(AssistantProgressMessage);
  });

  it('is never a source of Garcon commands', async () => {
    const { extractGarconCommands } = await import('../garcon-commands.js');
    const message = parseChatMessage({
      type: 'assistant-progress',
      timestamp,
      content: 'Running checks.\n<garcon-get-chat-id />',
    });
    expect(extractGarconCommands(message)).toBeNull();
  });
});
