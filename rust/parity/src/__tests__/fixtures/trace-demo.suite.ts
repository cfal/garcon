import { expect, setSystemTime, test } from 'bun:test';
import { GarconTestClient } from '../../../../../integration-tests/support/garcon-client.js';
import { aliasTraceFixture, ClientTrace } from '../../trace-sink.js';

test('names a top-level test and captures both client transports', async () => {
  const server = Bun.serve({
    hostname: '0.0.0.0',
    port: 0,
    async fetch(request, server) {
      if (new URL(request.url).pathname === '/ws' && server.upgrade(request)) return;
      return Response.json({ echoed: await request.json() }, {
        status: 201,
        headers: { 'x-content-type-options': 'nosniff' },
      });
    },
    websocket: {
      message(socket, data) {
        const { clientRequestId, sentAt } = JSON.parse(data.toString());
        socket.send(JSON.stringify({
          type: 'ws-pong',
          clientRequestId,
          sentAt,
          serverTime: new Date().toISOString(),
          processing: { outcome: 'unavailable' },
          serverInstanceId: 'fixture-instance',
        }));
        socket.send(JSON.stringify({
          type: 'chat-title-updated', chatId: '1234567890123456', title: 'Synthetic', clientRequestId: 'an-http-command',
        }));
      },
    },
  });
  try {
    const client = await GarconTestClient.connect(`http://127.0.0.1:${server.port}`);
    try {
      expect(await client.post('/sample?foo=bar', { body: 'request' })).toEqual({ echoed: { body: 'request' } });
      await client.ping();
      await client.waitForEvent((event) => event.type === 'chat-title-updated', 'synthetic broadcast');
    } finally {
      await client.close();
    }
  } finally {
    server.stop(true);
  }
});

test('assigns placeholders in exchange order rather than callback order', async () => {
  const origin = 'http://127.0.0.1:4099';
  const trace = new ClientTrace(process.env.GARCON_TEST_TRACE_DIR!, origin, null, (value) => value);
  const firstChat = String(Date.now() * 1000);
  const secondChat = String(Number(firstChat) + 1);
  const first = Promise.withResolvers<Response>();
  const slow = trace.http(new URL('/first', origin), {}, new Headers(), () => first.promise);
  trace.receive({ type: 'changed', chatId: secondChat });
  await trace.http(new URL('/second', origin), {}, new Headers(), async () =>
    Response.json({ chatId: secondChat, url: 'http://localhost:4242' }));
  first.resolve(Response.json({ chatId: firstChat, url: 'http://localhost:4141' }));
  await slow;
});

test('normalizes only the random suffix of scripted model markers', () => {
  const trace = new ClientTrace(process.env.GARCON_TEST_TRACE_DIR!, 'http://127.0.0.1:4099', null, (value) => value);
  trace.receive({
    type: 'scripted-markers',
    markers: [
      `SCRIPTED_OPENCODE_COMPACTION_PROMPT_${'a'.repeat(32)}`,
      `SCRIPTED_OPENCODE_COMPACTION_SUMMARY_${'b'.repeat(32)}`,
      `SCRIPTED_CLAUDE_ANSWER_${'c'.repeat(32)}`,
      `SCRIPTED_OPENCODE_COMPACTION_PROMPT_${'d'.repeat(31)}`,
      `SCRIPTED_CODEX_ESCALATE_FIRST_${'e'.repeat(32)}`,
      `SCRIPTED_OPENCODE_PERMISSION_QUESTION_${'f'.repeat(32)}`,
      `SCRIPTED_PI_INTERRUPT_PROMPT_${'a'.repeat(32)}`,
      `SCRIPTED_PI_STEER_STOP_INPUT_${'b'.repeat(32)}`,
      `SCRIPTED_PI_INTERRUPT_PROMPT_${'c'.repeat(32)}`,
      `SCRIPTED_PI_INTERRUPT_PROMPT_${'a'.repeat(32)}`,
      `SCRIPTED_PI_PERSIST_SEARCHABLE_${'d'.repeat(32)}`,
      `SCRIPTED_PI_SEARCH_PROMPT_${'e'.repeat(31)}`,
      `SCRIPTED_PI_FAILURES_HTTP500_PROMPT_${'f'.repeat(32)}`,
      `SCRIPTED_OPENCODE_QUEUE_FIRST_${'a'.repeat(32)}`,
      `SCRIPTED_OPENCODE_INTERRUPT_SECOND_${'b'.repeat(32)}`,
      `SCRIPTED_OPENCODE_QUEUE_FIRST_${'a'.repeat(32)}`,
    ],
  });
});

test('normalizes dates in the fixture server zone', async () => {
  setSystemTime(new Date('2026-11-30T10:30:00Z'));
  try {
    const origin = 'http://127.0.0.1:4099';
    const trace = new ClientTrace(process.env.GARCON_TEST_TRACE_DIR!, origin, null, (value) => value, 'Pacific/Kiritimati');
    const dates = { utc: '2026-11-30', fixtureLocal: '2026-12-01', other: '2026-12-02' };
    await trace.http(new URL('/dates', origin), {}, new Headers(), async () => Response.json(dates));
    trace.receive({ type: 'fixture-dates', ...dates });
  } finally {
    setSystemTime();
  }
});

test('aliases only the fixture literals registered for this trace', () => {
  const trace = new ClientTrace(process.env.GARCON_TEST_TRACE_DIR!, 'http://127.0.0.1:4099', null, (value) => value);
  aliasTraceFixture('fixtureRoot', '/test/fixture-root');
  aliasTraceFixture('terminalFence', 'synthetic-fence');
  aliasTraceFixture('cliExecutable', "'/test/node' '/project/cli.ts'", '/test/node /project/cli.ts', '/project/cli.ts');
  trace.receive({
    type: 'fixture-literals',
    tool: { command: "'/test/node' '/project/cli.ts' --config /test/fixture-root/config --watch synthetic-fence" },
    forms: ["'/test/node' '/project/cli.ts'", '/test/node /project/cli.ts', '/project/cli.ts', "'/project/cli.ts'"],
    nearMisses: ['/test/fixture-root-other/config', 'synthetic-fence-other', "'/project/cli.ts-helper' list"],
  });
});
