import { describe, expect, it } from 'bun:test';
import {
  AgentSwitchMessage,
  AssistantMessage,
  AssistantProgressMessage,
  BashToolUseMessage,
  CliRowMessage,
  CompactionMessage,
  ErrorMessage,
  GarconScriptToolUseMessage,
  GarconScriptUpdateMessage,
  PermissionResolvedMessage,
  ThinkingMessage,
  ToolResultMessage,
  TranscriptNoticeMessage,
  UserMessage,
} from '../chat-types.ts';
import { parseChatMessage } from '../chat-types.ts';
import {
  canonicalTranscriptEntryOptionalCategories,
  transcriptEntryCategoryForMessage,
} from '../transcript-entry-categories.ts';

const TS = '2026-09-07T00:00:00.000Z';

describe('transcript entry categories', () => {
  it('classifies the conversation spine and every optional category', () => {
    expect([
      new UserMessage(TS, 'question'),
      new AssistantMessage(TS, 'answer'),
      new AssistantProgressMessage(TS, 'progress update'),
      parseChatMessage({ type: 'assistant-progress', timestamp: TS, content: 'parsed progress' }),
      new CompactionMessage(TS, 'auto', 'summary'),
      new TranscriptNoticeMessage(TS, 'quarantined', {
        type: 'carryover-migration-quarantine',
        artifactId: 'artifact-1',
        errorCode: 'INVALID_ARTIFACT',
      }),
      new TranscriptNoticeMessage(TS, 'not imported', { type: 'history-not-imported' }),
    ].map(transcriptEntryCategoryForMessage)).toEqual([
      'conversation',
      'conversation',
      'conversation',
      'conversation',
      'conversation',
      'conversation',
      'conversation',
    ]);

    expect([
      new BashToolUseMessage(TS, 'tool-1', 'bun test'),
      new GarconScriptToolUseMessage(TS, 'garcon-script:tool-1', { code: 'return 1' }, 'ordinary'),
      new ToolResultMessage(TS, 'tool-1', { output: 'ok' }, false),
      new GarconScriptUpdateMessage(TS, 'garcon-script:tool-1', 'watch:0', 'watch', 'ok', 1,
        '3502b645-222b-49d2-ac39-1c91f9fb1174', 2),
      new ThinkingMessage(TS, 'reasoning'),
      new PermissionResolvedMessage(TS, 'permission-1', true),
      new ErrorMessage(TS, 'failed'),
      new CliRowMessage(TS, 'note', { style: 'notice' }, 'plain'),
      new TranscriptNoticeMessage(TS, 'preambles', {
        type: 'preamble-selection-changed',
        preambles: [],
      }),
      new AgentSwitchMessage(TS, 'claude', 'codex'),
    ].map(transcriptEntryCategoryForMessage)).toEqual([
      'tool-calls',
      'tool-calls',
      'tool-results',
      'tool-results',
      'reasoning',
      'permissions',
      'diagnostics',
      'diagnostics',
      'diagnostics',
      'handoffs',
    ]);
  });

  it('canonicalizes optional categories in contract order', () => {
    expect(canonicalTranscriptEntryOptionalCategories([
      'handoffs',
      'tool-results',
      'tool-calls',
      'tool-results',
    ])).toEqual(['tool-calls', 'tool-results', 'handoffs']);
  });
});
