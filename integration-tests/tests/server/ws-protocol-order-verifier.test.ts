import { expect, test } from 'bun:test';
import { AssistantMessage, TranscriptNoticeMessage } from '../../../contract/chat-types.js';
import {
  AgentRunFailedMessage, AgentRunFinishedMessage, ChatActivityUpdatedMessage, ChatListRefreshRequestedMessage,
  ChatMessagesMessage, ChatProcessingUpdatedMessage, ChatProjectPathUpdatedMessage, ChatSessionCreatedMessage,
  ChatSessionDeletedWsMessage, ChatSubscribedMessage,
  ChatTitleUpdatedMessage, ChatTranscriptReplacedMessage, ChatTransientFeedMutationMessage,
} from '../../../contract/ws-events.js';
import type { PrimaryWsServerMessage } from '../../../contract/ws-protocol.js';
import { GarconTestClient } from '../../support/garcon-client.js';
import { throwingRejectionOf } from '../../support/promise-assertions.js';
import { WsProtocolOrderVerifier } from '../../support/ws-protocol-order-verifier.js';

const timestamp = '2001-01-01T00:00:00.000Z';
const assistant = new AssistantMessage(timestamp, 'synthetic reply');
const notice = new TranscriptNoticeMessage(timestamp, 'synthetic notice', { type: 'chat-id-disclosure' });

function rows(first: number, last = first, turnId?: string, view = 'view', chatId = 'chat') {
  return new ChatMessagesMessage(chatId, view, first <= last ? [{ ordinal: first, message: assistant }] : [], first, last, [], turnId);
}

function notices(first: number) {
  return new ChatMessagesMessage('chat', 'view', [{ ordinal: first, message: notice }], first, first, []);
}

function page(first: number, last: number, through: number) {
  return new ChatSubscribedMessage('request', 'chat', 'view', [], first, last, last, through, last < through, [], {
    chatId: 'chat', transcriptViewId: 'view', serverInstanceId: 'server', transientRevision: 0, rows: [],
  });
}

function receive(...frames: PrimaryWsServerMessage[]): WsProtocolOrderVerifier {
  const verifier = new WsProtocolOrderVerifier();
  for (const frame of frames) verifier.receive(frame);
  return verifier;
}

test('accepts multiple turns, independent notices, bounded replay pages and view replacement', () => {
  receive(
    new ChatSessionCreatedMessage('chat'),
    rows(1, 2, 'first'),
    new AgentRunFinishedMessage('chat', 0, 'first'),
    notices(3),
    rows(4, 4, 'second'),
    page(1, 2, 4),
    rows(5, 6, 'second'),
    page(3, 4, 4),
    new AgentRunFailedMessage('chat', 'synthetic error', 'second'),
    rows(7),
    rows(1, 7),
    page(8, 12, 12),
    rows(10),
    rows(11),
    new ChatTranscriptReplacedMessage('chat', 'view', 'replacement', 40),
    rows(41, 42, 'second', 'replacement'),
    new AgentRunFinishedMessage('chat', 0, 'second'),
  );
});

test('accepts the start-compensation tail, unrelated live frames and recreation', () => {
  receive(
    rows(1, 4, 'failed'),
    new ChatSessionDeletedWsMessage('chat'),
    new ChatProcessingUpdatedMessage('chat', null),
    new AgentRunFailedMessage('chat', 'synthetic error', 'failed'),
    rows(5, 5, 'failed', 'view', 'other-chat'),
    new ChatSessionCreatedMessage('chat'),
    rows(1, 1, 'failed', 'recreated'),
  );
});

test('accepts same-ID start before the provider session is published', () => {
  receive(
    rows(1, 1, 'turn'),
    new AgentRunFinishedMessage('chat', 0, 'turn'),
    new ChatSessionDeletedWsMessage('chat'),
    new ChatProcessingUpdatedMessage('chat', 'running'),
    new ChatActivityUpdatedMessage('chat', 'working'),
    new ChatListRefreshRequestedMessage('chat-added', 'chat'),
    rows(1, 1, 'turn', 'recreated'),
    new ChatSessionCreatedMessage('chat'),
  );
});

test('accepts same-ID recreation without a running turn or provider session', () => {
  receive(
    rows(1),
    new ChatSessionDeletedWsMessage('chat'),
    new ChatListRefreshRequestedMessage('chat-added', 'chat'),
    new ChatActivityUpdatedMessage('chat', null),
    rows(1, 1, undefined, 'recreated'),
  );
});

test.each([
  new ChatProcessingUpdatedMessage('chat', null),
  new ChatListRefreshRequestedMessage('chat-added', null),
  new ChatListRefreshRequestedMessage('agent-handoff', 'chat'),
])('$type without recreation authority leaves the deletion fence intact', frame => {
  const verifier = receive(new ChatSessionDeletedWsMessage('chat'), frame);
  expect(() => verifier.receive(new ChatActivityUpdatedMessage('chat', null))).toThrow('deletion');
});

const oldViewMutation = new ChatTransientFeedMutationMessage('server', 'chat', 'view', 1, { kind: 'clear-run', runId: 'turn' });

test.each([
  rows(1),
  oldViewMutation,
  page(1, 1, 1),
  new ChatTranscriptReplacedMessage('chat', 'earlier-view', 'view', 1),
])('retires views learned from $type through same-ID recreation', frame => {
  const verifier = receive(
    frame,
    new ChatSessionDeletedWsMessage('chat'),
    new ChatProcessingUpdatedMessage('chat', 'running'),
    rows(1, 1, undefined, 'recreated'),
    page(1, 1, 1),
  );
  expect(() => verifier.receive(rows(1))).toThrow('retiredView');
  expect(() => verifier.receive(oldViewMutation)).toThrow('retiredView');
});

test('replacement retires the previous view even without any earlier rows', () => {
  const verifier = receive(new ChatTranscriptReplacedMessage('chat', 'view', 'replacement', 0), page(1, 1, 1));
  expect(() => verifier.receive(rows(1))).toThrow('retiredView');
  expect(() => verifier.receive(oldViewMutation)).toThrow('retiredView');
});

test('processing and list updates do not reset terminal tracking on an existing chat', () => {
  const verifier = receive(
    new AgentRunFinishedMessage('chat', 0, 'turn'),
    new ChatProcessingUpdatedMessage('chat', 'running'),
    new ChatListRefreshRequestedMessage('chat-added', 'chat'),
  );
  expect(() => verifier.receive(rows(2, 2, 'turn'))).toThrow('turnRows');
});

test.each([
  ['forward gap', rows(4)],
  ['backward repeat', rows(2)],
  ['inverted span', rows(3, 2)],
  ['unordered row ordinals', new ChatMessagesMessage('chat', 'view', [4, 3].map(ordinal => ({ ordinal, message: assistant })), 3, 4, [])],
  ['duplicate row ordinals', new ChatMessagesMessage('chat', 'view', [3, 3].map(ordinal => ({ ordinal, message: assistant })), 3, 4, [])],
  ['out-of-span row', new ChatMessagesMessage('chat', 'view', [{ ordinal: 2, message: assistant }], 3, 4, [])],
  ['repeat of ordinal-one notice', notices(1)],
  ['notice batch with a gap', notices(4)],
])('rejects %s', (_label, frame) => {
  const verifier = receive(rows(1, 2));
  expect(() => verifier.receive(frame)).toThrow('transcriptGaps');
});

test.each([
  new AgentRunFinishedMessage('chat', 0, 'turn'),
  new AgentRunFailedMessage('chat', 'synthetic error', 'turn'),
])('rejects live rows including ordinal one, and duplicate terminals after $type', terminal => {
  const verifier = receive(terminal);
  expect(() => verifier.receive(rows(1, 1, 'turn'))).toThrow('turnRows');
  expect(() => verifier.receive(rows(5, 5, 'turn'))).toThrow('turnRows');
  expect(() => verifier.receive(new AgentRunFailedMessage('chat', 'synthetic error', 'turn'))).toThrow('duplicateTerminal');
});

test('preserves the original-only late launch failure exception without accepting duplicate success', () => {
  const verifier = new WsProtocolOrderVerifier('original');
  const finished = new AgentRunFinishedMessage('chat', 0, 'turn');
  verifier.receive(finished);
  verifier.receive(new AgentRunFailedMessage('chat', 'synthetic rejection', 'turn'));
  expect(() => verifier.receive(finished)).toThrow('duplicateTerminal');
  expect(() => verifier.receive(rows(1, 1, 'turn'))).toThrow('turnRows');
});

test.each([
  rows(1),
  new ChatTransientFeedMutationMessage('server', 'chat', 'view', 1, { kind: 'clear-run', runId: 'turn' }),
  new ChatTitleUpdatedMessage('chat', 'synthetic title'),
  new ChatProjectPathUpdatedMessage('chat', '/new', '/new', '/old'),
  new ChatActivityUpdatedMessage('chat', null),
])('rejects $type after deletion', frame => {
  const verifier = receive(new ChatSessionDeletedWsMessage('chat'));
  expect(() => verifier.receive(frame)).toThrow('deletion');
});

const attachment = { terminalId: 'terminal', attachmentId: 'attachment' };
const terminal = {
  terminalId: attachment.terminalId, displaySequence: 1, title: null, initialWorkingDirectory: '/project',
  processStatus: 'running', attachmentStatus: 'attached', createdAt: timestamp, exitCode: null, latestOutputSequence: 0,
} as const;
const attached = { type: 'terminal-attached', terminal, attachmentId: attachment.attachmentId, replay: [] } as const;
const status = { type: 'terminal-status', terminal, attachmentId: attachment.attachmentId } as const;
const output = { type: 'terminal-output', ...attachment, sequence: 1, data: 'synthetic output' } as const;
const takeover = { type: 'terminal-taken-over', ...attachment, replacementClientId: 'replacement' } as const;
const terminated = { type: 'terminal-terminated', ...attachment } as const;

test('allows status and closure after takeover, and keeps attachments separate', () => {
  receive({ ...attached, replay: [] }, output, takeover, status, terminated,
    { ...attached, replay: [], attachmentId: 'replacement' }, { ...output, attachmentId: 'replacement' });
});

test.each([
  { ...attached, replay: [] },
  output,
  { type: 'terminal-output-fragment', ...attachment, sequence: 1, fragmentIndex: 0, fragmentCount: 2, dataBase64: 'eA==' },
  { type: 'terminal-replay-batch', ...attachment, chunks: [] },
  { type: 'terminal-replay-truncated', ...attachment, firstSequence: 2 },
] satisfies PrimaryWsServerMessage[])('rejects $type after attachment takeover', frame => {
  const verifier = receive(takeover);
  expect(() => verifier.receive(frame)).toThrow('terminalTakeover');
});

test.each([
  terminated,
  { type: 'terminal-error', ...attachment, code: 'terminal-unavailable', message: 'synthetic error' },
  { type: 'terminal-error', ...attachment, code: 'terminal-backpressure', message: 'synthetic error' },
] satisfies PrimaryWsServerMessage[])('rejects a frame after $type closes its attachment', frame => {
  const verifier = receive(frame, { ...output, attachmentId: 'replacement' });
  expect(() => verifier.receive(status)).toThrow('terminalClosure');
});

test('auth expiry fences all terminals on its socket without fencing other traffic', () => {
  const verifier = receive({ type: 'terminal-error', code: 'terminal-auth-expired', message: 'synthetic error' }, rows(1));
  expect(() => verifier.receive({ ...output, terminalId: 'another' })).toThrow('terminalAuth');
  receive(output);
});

class TestSocket extends EventTarget {
  readyState = 0;

  constructor() {
    super();
    queueMicrotask(() => {
      this.readyState = 1;
      this.dispatchEvent(new Event('open'));
    });
  }

  close(): void {
    this.readyState = 3;
    this.dispatchEvent(new Event('close'));
  }

  send(): void {}

  receive(data: string | Blob): void {
    this.dispatchEvent(new MessageEvent('message', { data }));
  }
}

test('client resets on reconnect and close reports ordered asynchronous receives', async () => {
  const sockets: TestSocket[] = [];
  const client = await GarconTestClient.connect('http://127.0.0.1', {
    createWebSocket: () => {
      const socket = new TestSocket();
      sockets.push(socket);
      return socket;
    },
  });
  sockets[0]!.receive(JSON.stringify(rows(3)));
  await client.disconnect();
  await client.reconnect();
  sockets[1]!.receive(new Blob([JSON.stringify(rows(5))]));
  sockets[1]!.receive(JSON.stringify(rows(7)));
  expect(await throwingRejectionOf(client.close())).toThrow('expected ordinal 6, received 7..7');
});
