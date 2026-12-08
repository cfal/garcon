import assert from 'node:assert/strict';
import { describe, expect, test } from 'bun:test';
import { captureStep, type CapturedSocket, type ReloadCaptureEvidence } from '../capture.js';
import type { StartedServer } from '../environment.js';
import { normalizeCapture } from '../normalize.js';
import { resolvePlaceholders } from '../placeholders.js';
import type { ScenarioStep } from '../scenario.js';
import { firstDifference } from '../wildcard.js';

// A controller stand-in for the WebSocket capture: `/ws-accept` upgrades,
// answers, and closes; `/ws-keep` upgrades and answers, including the
// operational notices triggered by the activation endpoint; `/ws-twice`
// answers the same request twice, the second time after `?delay=` ms.
function standIn(reload?: (socket: Bun.ServerWebSocket<string>) => void): StartedServer {
  const activationSocketClosed = Promise.withResolvers<void>();
  const listener = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    fetch(request, server) {
      const url = new URL(request.url);
      const path = url.pathname;
      if (['/ws-accept', '/ws-keep'].includes(path) && server.upgrade(request, { data: path })) return;
      if (path === '/ws-twice' && server.upgrade(request, { data: `${path}:${url.searchParams.get('delay') ?? 0}` })) return;
      if (path === '/ws-reload' && reload && server.upgrade(request, { data: path })) return;
      if (path === '/api/v1/chats/messages' && url.searchParams.get('purpose') === 'activation') {
        const chatId = url.searchParams.get('chatId');
        server.publish('activation', JSON.stringify({ type: 'chat-operational-notice', chatId: 'other' }));
        server.publish('activation', JSON.stringify({ type: 'chat-operational-notice', chatId, content: 'Drift' }));
        return activationSocketClosed.promise.then(() => Response.json({ chatId, messages: [] }));
      }
      return new Response('Sign in first', { status: 401, headers: { 'Content-Type': 'text/plain' } });
    },
    websocket: {
      open(socket: Bun.ServerWebSocket<string>) {
        if (socket.data === '/ws-reload') return;
        socket.subscribe('activation');
        socket.send(JSON.stringify({ type: 'ws-pong', clientRequestId: 'r1' }));
        if (socket.data === '/ws-accept') socket.close(4001, 'answered');
        if (socket.data.startsWith('/ws-twice:')) {
          socket.send(JSON.stringify({ type: 'ws-pong', clientRequestId: 'other' }));
          setTimeout(() => socket.send(JSON.stringify({ type: 'ws-pong', clientRequestId: 'r1', repeat: true })),
            Number(socket.data.split(':')[1]));
        }
      },
      message(socket) { if (socket.data === '/ws-reload') reload!(socket); },
      close() { activationSocketClosed.resolve(); },
    },
  });
  const origin = `http://127.0.0.1:${listener.port}`;
  return {
    origin,
    baseUrl: origin,
    port: String(listener.port),
    token: '',
    credentials: { username: 'parity', password: '' },
    dirs: {
      root: '/parity',
      configDir: '/parity/config',
      workspaceDir: '/parity/workspace',
      projectDir: '/parity/project',
      homeDir: '/parity/home',
    },
    fixture: [],
    pid: process.pid,
    startupMs: 0,
    logs: () => '',
    shutdown: async () => true,
      restart: async () => {
        throw new Error('The stand-in is never restarted');
      },
    dispose: async () => undefined,
    stop: async () => {
      listener.stop(true);
    },
  };
}

// What a step records, and what the recording holds after normalization.
async function capture(step: ScenarioStep, reload?: Parameters<typeof standIn>[0], witness?: (evidence: ReloadCaptureEvidence) => void) {
  const server = standIn(reload);
  try {
    const raw = await captureStep(server, step, resolvePlaceholders(server, step, new Map(), new Date()), witness) as CapturedSocket;
    return { raw, recorded: normalizeCapture(raw, server) };
  } finally {
    await server.stop();
  }
}

describe('captureStep on a WebSocket step', () => {
  test('records the raw HTTP response to a refused upgrade, and no close code', async () => {
    const { recorded } = await capture({ name: 'refused', ws: { path: '/ws-refuse', auth: 'none' } });
    expect(recorded).toEqual({
      request: { path: '/ws-refuse', auth: 'none', protocols: ['(default)'] },
      opened: false,
      protocol: '',
      frames: [],
      // The client's close code and reason for a refused upgrade are its own invention.
      close: null,
      refusal: { status: 401, contentType: 'text/plain', body: 'Sign in first' },
    });
  });

  test('records the replies and the close code of a connection the server accepted and closed', async () => {
    // The server closes long before the step's quiet time ends.
    const { raw, recorded } = await capture({
      name: 'accepted',
      ws: { path: '/ws-accept', auth: 'none', send: [{ type: 'ws-ping', clientRequestId: 'r1' }], quietMs: 5_000 },
    });
    expect(raw.opened).toBe(true);
    // The raw HTTP request is repeated only for a refused upgrade.
    expect(raw.refusal).toBeNull();
    expect(raw.frames).toEqual([{ type: 'ws-pong', clientRequestId: 'r1' }]);
    expect(raw.close).toEqual({ code: 4001, reason: 'answered' });
    assert.deepEqual(recorded, raw);
  });

  test('records no close for an accepted connection that is still open when the step ends', async () => {
    const { raw } = await capture({
      name: 'kept',
      ws: { path: '/ws-keep', auth: 'none', send: [{ type: 'ws-ping', clientRequestId: 'r1' }], frames: 1 },
    });
    expect(raw.opened).toBe(true);
    expect(raw.frames).toEqual([{ type: 'ws-pong', clientRequestId: 'r1' }]);
    expect(raw.close).toBeNull();
  });

  test('fails a frame-limited step when another correlated reply follows within the quiet time', async () => {
    await expect(capture({
      name: 'duplicate',
      ws: { path: '/ws-twice?delay=50', auth: 'none', send: [{ type: 'ws-ping', clientRequestId: 'r1' }], frames: 1 },
    })).rejects.toThrow('correlated frame after the limit of 1: [{"type":"ws-pong","clientRequestId":"r1","repeat":true}]');
  });

  test('ignores uncorrelated frames and replies after the quiet time that follows the frame limit', async () => {
    const { raw } = await capture({
      name: 'late',
      ws: { path: '/ws-twice?delay=600', auth: 'none', send: [{ type: 'ws-ping', clientRequestId: 'r1' }], frames: 1, quietMs: 200 },
    });
    expect(raw.frames).toEqual([{ type: 'ws-pong', clientRequestId: 'r1' }]);
  });

  test('captures the activation response and only the selected chat notice', async () => {
    const { raw, recorded } = await capture({
      name: 'activation',
      ws: { path: '/ws-keep', auth: 'none', activateChat: '{{username}}', frames: 1 },
    });
    expect(raw.frames).toEqual([{ type: 'chat-operational-notice', chatId: 'parity', content: 'Drift' }]);
    expect(raw.close).toBeNull();
    expect(recorded).toMatchObject({
      request: { activateChat: '{{username}}' },
      activation: { status: 200, body: { kind: 'json', value: { chatId: 'parity', messages: [] } } },
    });
  });
});

const command = { clientRequestId: 'reload', chatId: '1000000000000001' };
const progress = { ...command, type: 'chat-reload-progress', phase: 'preparing', rows: 0 };
const reading = { ...progress, phase: 'reading' };
const saving = { ...progress, phase: 'saving' };
const success = { ...command, type: 'chat-reloaded' };
const failure = { ...command, type: 'client-request-error', requestType: 'chat-reload', code: 'HISTORY_LOAD_FAILED' };
const reloadStep: ScenarioStep = {
  name: 'reload', ws: { path: '/ws-reload', frames: 2, waitForReloadTerminal: true, send: [{ ...command, type: 'chat-reload' }] },
};
const sendFrames = (frames: unknown[]) => (socket: Bun.ServerWebSocket<string>) => {
  for (const frame of frames) socket.send(JSON.stringify(frame));
};

describe('reload terminal capture', () => {
  for (const terminal of [success, failure]) {
    test(`waits past quiet for a correlated ${terminal.type} after progress`, async () => {
      const { raw } = await capture(reloadStep, socket => {
        socket.send(JSON.stringify(progress));
        setTimeout(() => socket.send(JSON.stringify(terminal)), 600);
      });
      expect(raw.frames).toEqual([progress, terminal]);
    });
  }

  test('refuses a terminal after the frame limit without discarding extra progress', async () => {
    await expect(capture(reloadStep, socket => {
      for (const frame of [progress, { ...progress, rows: 1 }, success]) socket.send(JSON.stringify(frame));
    })).rejects.toThrow('reload frame limit 2 exceeded: reload request reload');
  });

  test('folds only exact consecutive progress repeats before a delayed terminal and retains raw evidence', async () => {
    const step: ScenarioStep = { ...reloadStep, ws: { ...reloadStep.ws!, frames: 4 } };
    const expected = [progress, reading, saving, success];
    const ordinary = await capture(step, sendFrames(expected));
    const frames = [progress, progress, progress, reading, reading, saving];
    let evidence: ReloadCaptureEvidence | undefined;
    const repeated = await capture(step, socket => {
      sendFrames(frames)(socket);
      setTimeout(() => socket.send(JSON.stringify(success)), 600);
    }, value => { evidence = value; });
    expect(firstDifference(ordinary.recorded, repeated.recorded)).toBeNull();
    expect(firstDifference(repeated.recorded, ordinary.recorded)).toBeNull();
    expect(evidence?.frames.map(({ frame }) => frame)).toEqual([...frames, success]);
    expect(evidence).toMatchObject({ rawCount: 7, retainedCount: 4 });
    expect(evidence!.frames.at(-1)!.elapsedMs - evidence!.frames.at(-2)!.elapsedMs).toBeGreaterThan(400);
  });

  test('compares missing and reordered phases literally', async () => {
    const step: ScenarioStep = { ...reloadStep, ws: { ...reloadStep.ws!, frames: 4 } };
    const ordinary = await capture(step, sendFrames([progress, reading, saving, success]));
    for (const frames of [[progress, saving, success], [progress, saving, reading, success]]) {
      const changed = await capture(step, sendFrames(frames));
      expect(firstDifference(ordinary.recorded, changed.recorded)?.path).toStartWith('$.frames');
    }
  });

  for (const [reason, frames] of [
    ['changed row count', [progress, reading, { ...reading, rows: 1 }, saving, success]],
    ['changed payload field', [progress, reading, { ...reading, detail: true }, saving, success]],
    ['non-consecutive repeat', [progress, reading, saving, reading, success]],
    ['repeat with invalid rows', [progress, { ...reading, rows: -1 }, { ...reading, rows: -1 }, saving, success]],
  ] as const) {
    test(`does not fold ${reason}`, async () => {
      const step: ScenarioStep = { ...reloadStep, ws: { ...reloadStep.ws!, frames: 4 } };
      await expect(capture(step, sendFrames([...frames]))).rejects.toThrow('reload frame limit 4 exceeded');
    });
  }

  test('rejects a duplicate terminal even when the first fills the frame limit', async () => {
    await expect(capture(reloadStep, sendFrames([progress, success, success]))).rejects.toThrow('duplicate reload terminal');
  });

  test('rejects progress after the terminal even when the terminal fills the frame limit', async () => {
    await expect(capture(reloadStep, sendFrames([progress, success, progress]))).rejects.toThrow('reload progress after terminal');
  });

  test('bounds raw repeats independently of the retained frame limit', async () => {
    await expect(capture(reloadStep, sendFrames(Array.from({ length: 257 }, () => progress))))
      .rejects.toThrow('raw reload frame limit 256 exceeded');
  });

  for (const [reason, terminal] of [
    ['no terminal', null],
    ['wrong request', { ...success, clientRequestId: 'other' }],
    ['wrong chat', { ...success, chatId: 'other' }],
    ['wrong request type', { ...failure, requestType: 'chat-subscribe' }],
  ] as const) {
    test(`rejects peer close before the reload terminal: ${reason}`, async () => {
      await expect(capture(reloadStep, socket => {
        socket.send(JSON.stringify(progress));
        if (terminal) socket.send(JSON.stringify(terminal));
        socket.close(4001, 'no reply');
      })).rejects.toThrow(/missing chat-reloaded or client-request-error after peer close 4001 \(no reply\).*last phase preparing/);
    });
  }

  test('progress repeats alone do not renew the absolute deadline or complete the request', async () => {
    let heartbeat: Timer | undefined;
    try {
      await expect(capture(reloadStep, socket => {
        const send = () => socket.send(JSON.stringify(progress));
        send();
        heartbeat = setInterval(send, 500);
      })).rejects.toThrow(/missing chat-reloaded or client-request-error after 15000 ms deadline.*1 retained of .*last phase preparing/);
    } finally {
      clearInterval(heartbeat);
    }
  }, 20_000);

  test('leaves an upgrade refusal on the ordinary capture path', async () => {
    const { raw } = await capture(reloadStep);
    expect(raw.frames).toEqual([]);
    expect(raw.refusal?.status).toBe(401);
  });

});
