import type { ChatSnapshotResponse } from '../../../../../common/chat-snapshot.ts';
import {
  AssistantMessage, AskUserQuestionToolUseMessage, CliRowMessage, ErrorMessage, PermissionRequestMessage,
  ToolResultMessage, TranscriptNoticeMessage, UserMessage,
} from '../../../../../common/chat-types.ts';

export function statusFixture(mode: string, view: ChatSnapshotResponse): ChatSnapshotResponse {
  const timestamp = view.observedAt;
  const transcriptViewId = view.transientFeed.transcriptViewId;
  const row = (message: AssistantMessage | CliRowMessage | ErrorMessage | ToolResultMessage
    | TranscriptNoticeMessage | UserMessage, index: number) => ({ ordinal: index + 2, message });
  if (mode === 'status-render-messages') {
    const messages = [
      new UserMessage(timestamp, 'Synthetic image', [{ data: 'data:image/png;base64,YQ==', name: 'synthetic.png', mimeType: 'image/png' }]),
      new ToolResultMessage(timestamp, 'tool-1', { data: 'ordinary-data', preview: 'data:image/png;base64,YQ==' }, false),
      new CliRowMessage(timestamp, 'Synthetic notice', { style: 'notice' }, 'plain', 'Synthetic notice title'),
      new CliRowMessage(timestamp, 'Synthetic error', { style: 'error' }, 'plain'),
      new CliRowMessage(timestamp, 'Synthetic info', { style: 'info' }, 'markdown', 'Synthetic info title'),
      new ErrorMessage(timestamp, 'Synthetic provider error'),
      new CliRowMessage(timestamp, '**Synthetic custom**', { style: 'custom',
        customStyle: { lightAccent: '#7c3aed', darkAccent: '#c4b5fd' } }, 'markdown', 'Synthetic custom title'),
      new UserMessage(timestamp, 'Synthetic context', undefined, undefined, { origin: 'cli', style: 'info', title: 'Synthetic title' }),
      new UserMessage(timestamp, 'Synthetic collapsed context', undefined, undefined, { origin: 'cli', disclosure: 'collapsed' }),
      new TranscriptNoticeMessage(timestamp, 'Synthetic provider retry', undefined, 'Provider retry'),
      new AssistantMessage(timestamp, '\x1bSynthetic\x07\u009b\u202e' + 'x'.repeat(5000)),
    ].map(row);
    view.chat.projectPath = '/synthetic\x1b\x07\u009b\u202e';
    view.chat.title = 'Synthetic\x1b\x07\u009b\u202e';
    view.chat.tags = ['cli', 'review'];
    view.transcript = { availability: 'available', transcriptViewId, messages, lastOrdinal: 12,
      pageOldestOrdinal: 2, pageNewestOrdinal: 12, nextBeforeOrdinal: 2, hasMore: true };
    view.processingPhase = 'running';
  } else if (mode === 'status-render-queue') {
    view.control.queue = {
      ...view.control.queue,
      entries: [{ id: 'queued-1', content: 'Synthetic queued prompt', kind: 'turn', attachments: [],
        revision: 1, createdAt: timestamp, updatedAt: timestamp }],
      steeringEntryId: 'queued-1',
      pause: { id: 'pause-1', kind: 'manual', pausedAt: timestamp },
    };
  } else if (mode.includes('-status-question-')) {
    const shape = mode.slice(mode.indexOf('-status-question-') + '-status-question-'.length);
    const option = { id: 'fast', label: 'Fast' };
    const options = !['text', 'empty', 'mixed-text'].includes(shape) ? [option] : [];
    const questions = [{ id: 'details', prompt: 'Synthetic question', options,
      allowFreeText: ['text', 'text-options', 'all', 'mixed-text'].includes(shape),
      allowNotes: ['notes', 'all'].includes(shape) }];
    if (shape.startsWith('mixed-')) questions.push({ id: 'empty', prompt: 'Continue?', options: [], allowFreeText: false, allowNotes: false });
    const permissionOccurrenceId = 'permission-1';
    view.transientFeed = {
      ...view.transientFeed, transientRevision: 1,
      rows: [{ permissionOccurrenceId, runId: 'run-1', transcript: { transcriptViewId, afterOrdinal: 0 },
        displayOrder: 0, message: new PermissionRequestMessage(timestamp, permissionOccurrenceId,
          new AskUserQuestionToolUseMessage(timestamp, 'tool-1', 'Choose a mode', questions)) }],
    };
  }
  return view;
}
