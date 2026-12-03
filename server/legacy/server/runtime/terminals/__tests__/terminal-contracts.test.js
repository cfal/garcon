import { describe, expect, it } from 'bun:test';
import {
  parseTerminalCreateRequest,
  parseTerminalCreateResponse,
  parseTerminalListResponse,
  parseTerminalMetadata,
  parseTerminalRenameRequest,
  parseTerminalRenameResponse,
  parseTerminalStreamClientMessage,
  parseTerminalStreamServerMessage,
  parseTerminalTerminateRequest,
  parseTerminalTerminateResponse,
  terminalIdForMessage,
  TERMINAL_TITLE_MAX_LENGTH,
} from '../../../../../../common/terminal.ts';
import {
  isTerminalStreamClientMessageType,
  parsePrimaryWsClientMessage,
  parsePrimaryWsServerMessage,
  TERMINAL_STREAM_CLIENT_MESSAGE_TYPES,
} from '../../../../../../common/ws-protocol.ts';

const metadata = {
  terminalId: 'terminal-1',
  displaySequence: 1,
  title: null,
  initialWorkingDirectory: '/workspace',
  processStatus: 'running',
  attachmentStatus: 'detached',
  createdAt: '2026-07-13T00:00:00.000Z',
  exitCode: null,
  latestOutputSequence: 2,
};

describe('terminal contracts', () => {
  it('parses control requests and responses', () => {
    expect(
      parseTerminalCreateRequest({
        requestId: 'create-1',
        requestedInitialWorkingDirectory: '/workspace',
      }),
    ).toEqual({
      requestId: 'create-1',
      requestedInitialWorkingDirectory: '/workspace',
    });
    expect(
      parseTerminalTerminateRequest({
        terminalId: 'terminal-1',
        requestId: 'delete-1',
      }),
    ).toEqual({ terminalId: 'terminal-1', requestId: 'delete-1' });
    expect(
      parseTerminalRenameRequest({
        terminalId: 'terminal-1',
        title: '  Build logs  ',
      }),
    ).toEqual({ terminalId: 'terminal-1', title: 'Build logs' });
    expect(
      parseTerminalRenameRequest({ terminalId: 'terminal-1', title: '   ' }),
    ).toEqual({ terminalId: 'terminal-1', title: null });
    expect(
      parseTerminalListResponse({ success: true, terminals: [metadata] }),
    ).toEqual({
      success: true,
      terminals: [metadata],
    });
    expect(
      parseTerminalCreateResponse({ success: true, terminal: metadata }),
    ).toEqual({
      success: true,
      terminal: metadata,
    });
    expect(
      parseTerminalTerminateResponse({
        success: true,
        terminalId: 'terminal-1',
        terminal: metadata,
      }),
    ).toEqual({ success: true, terminalId: 'terminal-1', terminal: metadata });
    expect(
      parseTerminalRenameResponse({
        success: true,
        terminalId: 'terminal-1',
        title: 'Build logs',
      }),
    ).toEqual({ success: true, terminalId: 'terminal-1', title: 'Build logs' });
  });

  it('requires normalized titles in terminal metadata and responses', () => {
    const { title: _title, ...missingTitle } = metadata;

    expect(parseTerminalMetadata(missingTitle)).toBeNull();
    expect(
      parseTerminalMetadata({ ...metadata, title: ' Build logs ' }),
    ).toBeNull();
    expect(
      parseTerminalRenameResponse({
        success: true,
        terminalId: 'terminal-1',
        title: '',
      }),
    ).toBeNull();
  });

  it('round-trips every client stream message', () => {
    const messages = [
      {
        type: 'terminal-attach',
        terminalId: 'terminal-1',
        clientId: 'client-1',
        afterSequence: 0,
        intent: 'restore',
      },
      { type: 'terminal-input', terminalId: 'terminal-1', data: 'pwd\n' },
      { type: 'terminal-detach', terminalId: 'terminal-1', attachmentId: 'attachment' },
      {
        type: 'terminal-resize',
        terminalId: 'terminal-1',
        cols: 120,
        rows: 40,
      },
    ];
    for (const message of messages) {
      expect(
        parseTerminalStreamClientMessage(JSON.parse(JSON.stringify(message))),
      ).toEqual(message);
    }
  });

  it('routes every terminal request type through the primary contract', () => {
    expect(TERMINAL_STREAM_CLIENT_MESSAGE_TYPES).toEqual([
      'terminal-attach',
      'terminal-input',
      'terminal-resize',
      'terminal-detach',
    ]);
    for (const type of TERMINAL_STREAM_CLIENT_MESSAGE_TYPES) {
      expect(isTerminalStreamClientMessageType(type)).toBe(true);
    }
    expect(isTerminalStreamClientMessageType('chat-subscribe')).toBe(false);
    expect(
      parsePrimaryWsClientMessage({
        type: 'terminal-input',
        terminalId: 'terminal-1',
        data: 'pwd\n',
      }),
    ).toEqual({
      type: 'terminal-input',
      terminalId: 'terminal-1',
      data: 'pwd\n',
    });
    expect(
      parsePrimaryWsClientMessage({ type: 'ws-ping', sentAt: 42 }),
    ).toMatchObject({ type: 'ws-ping', sentAt: 42 });
  });

  it('round-trips every server stream message', () => {
    const messages = [
      {
        type: 'terminal-attached',
        terminal: metadata,
        replay: [{ sequence: 2, data: 'ok' }],
      },
      {
        type: 'terminal-output',
        terminalId: 'terminal-1',
        sequence: 3,
        data: 'next',
      },
      {
        type: 'terminal-replay-batch',
        terminalId: 'terminal-1',
        chunks: [{ sequence: 3, dataBase64: 'bmV4dA==' }],
      },
      {
        type: 'terminal-output-fragment',
        terminalId: 'terminal-1',
        sequence: 3,
        fragmentIndex: 0,
        fragmentCount: 1,
        dataBase64: 'bmV4dA==',
      },
      { type: 'terminal-status', terminal: metadata },
      {
        type: 'terminal-taken-over',
        terminalId: 'terminal-1',
        replacementClientId: 'client-2',
      },
      { type: 'terminal-terminated', terminalId: 'terminal-1' },
      {
        type: 'terminal-replay-truncated',
        terminalId: 'terminal-1',
        firstSequence: 2,
      },
      {
        type: 'terminal-error',
        terminalId: 'terminal-1',
        code: 'terminal-not-attached',
        message: 'Not attached',
      },
    ];
    for (const message of messages) {
      expect(
        parseTerminalStreamServerMessage(JSON.parse(JSON.stringify(message))),
      ).toEqual(message);
      expect(terminalIdForMessage(message)).toBe(metadata.terminalId);
    }
  });

  it('leaves connection-wide terminal errors unscoped', () => {
    expect(terminalIdForMessage({
      type: 'terminal-error',
      code: 'terminal-auth-expired',
      message: 'Terminal authorization expired.',
    })).toBeNull();
  });

  it('parses chat and terminal messages through the primary server contract', () => {
    expect(
      parsePrimaryWsServerMessage({
        type: 'terminal-error',
        code: 'terminal-auth-expired',
        message: 'Terminal authorization expired.',
      }),
    ).toEqual({
      type: 'terminal-error',
      code: 'terminal-auth-expired',
      message: 'Terminal authorization expired.',
    });
    expect(
      parsePrimaryWsServerMessage({
        type: 'ws-pong',
        clientRequestId: 'request-1',
        sentAt: 42,
        serverTime: '2026-07-16T00:00:00.000Z',
        processing: { outcome: 'snapshot', chats: [] },
        serverInstanceId: 'server-instance-test',
      }),
    ).toMatchObject({ type: 'ws-pong', clientRequestId: 'request-1' });
  });

  it('rejects malformed and oversized messages', () => {
    expect(
      parseTerminalCreateRequest({
        requestId: '',
        requestedInitialWorkingDirectory: null,
      }),
    ).toBeNull();
    expect(
      parseTerminalTerminateRequest({ terminalId: 'terminal-1' }),
    ).toBeNull();
    expect(
      parseTerminalCreateRequest({
        requestId: 'x'.repeat(257),
        requestedInitialWorkingDirectory: null,
      }),
    ).toBeNull();
    expect(
      parseTerminalTerminateRequest({
        terminalId: 'terminal-1',
        requestId: 'x'.repeat(257),
      }),
    ).toBeNull();
    expect(parseTerminalRenameRequest({ terminalId: 'terminal-1' })).toBeNull();
    expect(
      parseTerminalRenameRequest({
        terminalId: 'terminal-1',
        title: 'x'.repeat(TERMINAL_TITLE_MAX_LENGTH + 1),
      }),
    ).toBeNull();
    expect(
      parseTerminalRenameRequest({
        terminalId: 'terminal-1',
        title: 'build\nlogs',
      }),
    ).toBeNull();
    expect(
      parseTerminalTerminateRequest({
        terminalId: 'x'.repeat(257),
        requestId: 'delete-1',
      }),
    ).toBeNull();
    expect(
      parseTerminalStreamClientMessage({
        type: 'terminal-attach',
        terminalId: 'terminal-1',
        clientId: 'client-1',
        afterSequence: -1,
        intent: 'restore',
      }),
    ).toBeNull();
    expect(
      parseTerminalStreamClientMessage({
        type: 'terminal-resize',
        terminalId: 'terminal-1',
        cols: 0,
        rows: 24,
      }),
    ).toBeNull();
    expect(
      parseTerminalStreamClientMessage({
        type: 'terminal-input',
        terminalId: 'terminal-1',
        data: 'x'.repeat(64 * 1024 + 1),
      }),
    ).toBeNull();
    expect(
      parseTerminalStreamServerMessage({
        type: 'terminal-error',
        code: 'unknown-code',
        message: 'No',
      }),
    ).toBeNull();
  });
});
