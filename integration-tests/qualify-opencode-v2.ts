import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import {
  FakeChatCompletionsModel,
  chatCompletionsText as text,
  chatCompletionsToolUse as tool,
} from './support/fake-chat-completions-model.js';

if (!Bun.argv[2]) throw new Error('Pass the path to @opencode/cli 2.6.4');
const binary = resolve(Bun.argv[2]);
const version = Bun.spawnSync([binary, '--version'], { env: { PATH: process.env.PATH } });
assert.equal(version.exitCode, 0);
assert.equal(version.stdout.toString().trim(), 'opencode v2.6.4');
const modelRef = { providerID: 'garcon-fake', id: 'fake-model' };
const summary = '## Objective\n- Complete a synthetic fixture.';

interface Message {
  id: string;
  type: string;
  status?: string;
  text?: string;
}

async function deadline<T>(promise: Promise<T>, label: string) {
  let timer: ReturnType<typeof setTimeout>;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(`Timed out waiting for ${label}`)), 20_000);
  });
  return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
}

async function fixture() {
  const temp = join(homedir(), 'tmp');
  await mkdir(temp, { recursive: true });
  const home = await mkdtemp(join(temp, 'garcon-opencode-'));
  const model = FakeChatCompletionsModel.start();
  const config = JSON.stringify({
    enabled_providers: ['garcon-fake'],
    model: 'garcon-fake/fake-model',
    small_model: 'garcon-fake/fake-model',
    agent: { title: { disable: true }, summary: { disable: true } },
    provider: {
      'garcon-fake': {
        name: 'Garcon Fake',
        npm: '@ai-sdk/openai-compatible',
        models: { 'fake-model': { name: 'Fake', tool_call: true, limit: { context: 100_000, output: 10_000 } } },
        options: { apiKey: 'synthetic', baseURL: model.baseUrl + '/v1' },
      },
    },
  });
  const configDirectory = join(home, 'config', 'opencode');
  await mkdir(configDirectory, { recursive: true });
  await Bun.write(join(configDirectory, 'service.json'), JSON.stringify({ hostname: '0.0.0.0' }), { mode: 0o600 });
  const env = {
    PATH: process.env.PATH,
    HOME: home,
    XDG_CONFIG_HOME: join(home, 'config'),
    XDG_DATA_HOME: join(home, 'data'),
    XDG_CACHE_HOME: join(home, 'cache'),
    XDG_STATE_HOME: join(home, 'state'),
    OPENCODE_CONFIG_CONTENT: config,
    OPENCODE_SESSION_ID: 'ses_polluted',
    OPENCODE_DISABLE_MODELS_FETCH: '1',
    OPENCODE_DISABLE_AUTOUPDATE: '1',
  };

  async function cli(...args: string[]) {
    const child = Bun.spawn([binary, ...args], { cwd: home, env, stdin: 'ignore', stdout: 'pipe', stderr: 'ignore' });
    const output = new Response(child.stdout).text();
    const [status, out] = await deadline(Promise.all([child.exited, output]), args.join(' '))
      .finally(() => { if (child.exitCode === null) child.kill(); });
    assert.equal(status, 0, args.join(' '));
    return out.trim();
  }

  async function connect() {
    const directory = await cli('debug', 'paths', 'state');
    assert.equal(directory, join(env.XDG_STATE_HOME, 'opencode'));
    const file = join(directory, 'service.json');
    const url = await cli('service', 'start');
    const registration = await Bun.file(file).json() as {
      id: string; pid: number; version: string; url: string; password: string;
    };
    assert.equal(url, registration.url);
    assert.match(url, /^http:\/\/(0\.0\.0\.0|127\.0\.0\.1):\d+$/);
    assert.ok(registration.password);
    assert.ok(registration.id);
    assert.ok(Number.isSafeInteger(registration.pid) && registration.pid > 1);
    assert.equal(registration.version, '2.6.4');
    const base = url.replace('0.0.0.0', '127.0.0.1') + '/api';
    const request = (path: string, body?: object, method = body ? 'POST' : 'GET') => fetch(base + path, {
      method,
      redirect: 'error',
      headers: {
        authorization: `Basic ${btoa('opencode:' + registration.password)}`,
        'content-type': 'application/json',
        'accept-encoding': 'identity',
      },
      body: body ? JSON.stringify(body) : undefined,
      signal: path === '/event' ? undefined : AbortSignal.timeout(20_000),
    });
    const api = async <T = unknown>(path: string, body?: object) => {
      const response = await request(path, body);
      assert.ok(response.ok, `${path} returned ${response.status}`);
      const result = await response.json() as { data: T };
      return result.data;
    };
    const create = async (): Promise<string> => (await api<{ id: string }>('/session', {
      location: { directory: home },
      model: modelRef,
      permissions: [{ action: '*', resource: '*', effect: 'allow' }],
    })).id;
    const prompt = async (id: string, label: string) => {
      const sent = await api<{ id: string; sessionID: string }>('/session/' + id + '/prompt', {
        id: 'msg_' + label, text: label, delivery: 'steer',
      });
      assert.equal(sent.id, 'msg_' + label);
      assert.equal(sent.sessionID, id);
    };
    const idle = async (id: string) => {
      assert.equal((await request('/experimental/session/' + id + '/wait', {})).status, 204);
    };
    const interrupt = async (id: string) => {
      const response = await request('/session/' + id + '/interrupt', {});
      assert.equal(response.status, 200);
      return response.json();
    };
    const history = (id: string) => api<Message[]>('/session/' + id + '/message?order=asc');
    const response = await request('/info');
    assert.equal(response.status, 200);
    const info = await response.json() as { pid: number; version: string };
    assert.equal(info.pid, registration.pid);
    assert.equal(info.version, registration.version);
    assert.equal((await Bun.file(file).json() as typeof registration).id, registration.id);
    const crash = async () => {
      const current = await Bun.file(file).json() as typeof registration;
      assert.equal(current.id, registration.id);
      assert.equal(current.pid, info.pid);
      process.kill(info.pid, 'SIGKILL');
    };
    return { api, request, create, prompt, idle, interrupt, history, crash, pid: info.pid, generation: registration.id };
  }

  async function close() {
    try {
      await cli('service', 'stop');
    } finally {
      model.stop();
      await rm(home, { recursive: true, force: true });
    }
  }
  return { model, connect, close, cli };
}

type Fixture = Awaited<ReturnType<typeof fixture>>;
type Server = Awaited<ReturnType<Fixture['connect']>>;

interface Frame {
  id: string;
  type: string;
  data: {
    stream?: string;
    sessionID?: string;
    assistantMessageID?: string;
    inboxID?: string;
    inputID?: string;
    reason?: string;
    parentID?: string;
    id?: string;
    metadata?: { sessionID?: string };
    item?: { type: string; payload: { metadata?: { source: string; childID: string } } };
    text?: string;
  };
}

async function subscribe(server: Server) {
  const events: Frame[] = [];
  const response = await server.request('/event');
  assert.equal(response.status, 200);
  const reader = response.body!.pipeThrough(new TextDecoderStream()).getReader();
  let pending = '';
  async function until(match: (event: Frame) => boolean) {
    while (!events.some(match)) {
      const result = await reader.read();
      assert.ok(!result.done);
      pending += result.value;
      const frames = pending.split('\n\n');
      pending = frames.pop()!;
      for (const frame of frames) {
        if (frame.startsWith('data:')) events.push(JSON.parse(frame.slice(5)));
      }
    }
  }
  try {
    await deadline(until(e => e.type === 'server.connected'), 'server.connected');
    assert.equal(events[0].type, 'server.connected');
    assert.ok(events[0].data.stream);
  } catch (failure) {
    await reader.cancel();
    throw failure;
  }
  const select = (id: string, type: string) =>
    events.filter(e => e.data.sessionID === id && e.type === 'session.' + type);
  const completed = (id: string, n: number) =>
    deadline(until(() => select(id, 'execution.succeeded').length >= n), 'execution terminal');
  async function disconnected() {
    for (;;) {
      const result = await reader.read().catch(() => ({ done: true }));
      if (result.done) return;
    }
  }
  return { select, until, completed, disconnected, close: () => reader.cancel() };
}

async function check(name: string, run: (input: Fixture) => Promise<void>) {
  const input = await fixture();
  try {
    await run(input);
    input.model.assertSettled();
    console.log('Checked', name);
  } finally {
    await input.close();
  }
}

await check('interleaved sessions, two steers, auto and manual compaction', async ({ model, connect }) => {
  const server = await connect();
  const stream = await subscribe(server);
  try {
    const a = await server.create();
    const b = await server.create();
    const held = model.scriptHeldTurn([text('held')]);
    await server.prompt(a, 'a');
    await deadline(held.requested, 'held prompt');
    model.scriptTurn([text('equal')]);
    await server.prompt(b, 'b');
    await server.idle(b);
    await server.prompt(a, 'first');
    await server.prompt(a, 'second');
    model.scriptTurn([text('equal')]);
    held.release();
    await server.idle(a);
    assert.deepEqual(model.requests().map(r => r.userTexts), [['a'], ['b'], ['a', 'first', 'second']]);

    model.scriptFault({
      kind: 'http-error', status: 400, message: 'Request body too large', code: 'context_length_exceeded',
    });
    model.scriptTurn([text(summary)]);
    model.scriptTurn([text('after')]);
    await server.prompt(b, 'overflow');
    await server.idle(b);
    model.scriptTurn([text(summary)]);
    await server.api('/session/' + a + '/compact', { id: 'msg_compact' });
    await server.idle(a);
    await stream.completed(a, 2);

    for (const id of [a, b]) {
      const events = (type: string) => stream.select(id, type);
      const inputs = id === a ? ['msg_a', 'msg_first', 'msg_second', 'msg_compact'] : ['msg_b', 'msg_overflow'];
      for (const type of ['inbox.enqueued', 'inbox.delivered']) {
        assert.deepEqual(events(type).map(e => e.data.inboxID), inputs);
      }
      assert.equal(events('execution.started').length, 2);
      assert.equal(events('execution.succeeded').length, 2);
      const rows = await server.history(id);
      const assistants = rows.filter(row => row.type === 'assistant').map(row => row.id);
      for (const type of ['step.started', 'text.ended']) {
        assert.deepEqual(events(type).map(e => e.data.assistantMessageID), assistants);
      }
      assert.deepEqual(events('text.ended').map(e => e.data.text), id === a ? ['held', 'equal'] : ['equal', 'after']);
      const reason = id === a ? 'manual' : 'auto';
      const started = events('compaction.started');
      assert.deepEqual(started.map(e => e.data.reason), [reason]);
      assert.deepEqual(events('compaction.ended').map(e => e.data.reason), [reason]);
      assert.equal(started[0].data.inputID, id === a ? 'msg_compact' : undefined);
      const boundary = started[0].data.inputID ?? started[0].id.replace(/^evt_/, 'msg_');
      assert.deepEqual(rows.filter(r => r.type === 'compaction').map(r => [r.id, r.status]), [[boundary, 'completed']]);
    }
  } finally {
    await stream.close();
  }
});

function identityTool(id: string) {
  return tool(id, 'shell', { command: 'printf "%s" "$OPENCODE_SESSION_ID"', description: 'Read fixture identity' });
}

await check('native shell identity across concurrent, resumed and forked sessions', async ({ model, connect }) => {
  const first = await connect();
  const a = await first.create();
  const b = await first.create();
  const held = model.scriptHeldTurn([identityTool('a_tool')]);
  await first.prompt(a, 'a');
  await deadline(held.requested, 'first shell prompt');
  model.scriptTurn([identityTool('b_tool')]);
  model.scriptTurn([text('b_done')]);
  await first.prompt(b, 'b');
  await first.idle(b);
  model.scriptTurn([text('a_done')]);
  held.release();
  await first.idle(a);
  const next = await connect();
  const fork = await next.api<{ id: string }>('/session/' + a + '/fork', {});
  for (const [id, label] of [[fork.id, 'fork'], [a, 'resume']]) {
    model.scriptTurn([identityTool(label)]);
    model.scriptTurn([text('done')]);
    await next.prompt(id, label);
    await next.idle(id);
  }
  const results = model.requests().flatMap(r => r.toolResults.map(t => [t.toolCallId, t.content]));
  for (const [call, session] of [['a_tool', a], ['b_tool', b], ['fork', fork.id], ['resume', a]]) {
    const matching = results.filter(([id]) => id === call);
    assert.ok(matching.length > 0);
    assert.ok(matching.every(([, value]) => value === session));
  }
});

for (const overlap of [false, true]) {
  await check(overlap ? 'child report joins a newer prompt' : 'child report wakes idle parent', async ({ model, connect }) => {
    const server = await connect();
    const stream = await subscribe(server);
    const child = Promise.withResolvers<void>();
    const fresh = Promise.withResolvers<void>();
    const requested = Promise.withResolvers<void>();
    try {
      const root = await server.create();
      model.scriptTurn([tool('delegate', 'subagent', { agent: 'general', description: 'Exercise', prompt: 'child' })]);
      for (let i = 0; i < (overlap ? 5 : 4); i++) {
        model.scriptTurn(async r => {
          if (r.sessionIdHeader !== root && !r.toolResults.length) {
            await child.promise;
            return [identityTool('child_shell')];
          }
          if (r.lastUserText === 'fresh') {
            requested.resolve();
            await fresh.promise;
          }
          return [text('reply')];
        });
      }
      await server.prompt(root, 'parent');
      await stream.completed(root, 1);
      const [call] = stream.select(root, 'tool.success');
      assert.equal(call.data.id, 'delegate');
      const childID = call.data.metadata?.sessionID;
      assert.ok(childID);
      assert.equal(stream.select(childID, 'created')[0].data.parentID, root);
      if (overlap) {
        await server.prompt(root, 'fresh');
        await deadline(requested.promise, 'new parent request');
      }
      child.resolve();
      await deadline(stream.until(e => e.type === 'session.inbox.enqueued' &&
        e.data.sessionID === root && e.data.item?.type === 'synthetic'), 'child report');
      fresh.resolve();
      await stream.completed(root, 2);
      const [report] = stream.select(root, 'inbox.enqueued').filter(e => e.data.item?.type === 'synthetic');
      const metadata = report.data.item?.payload.metadata;
      assert.equal(metadata?.source, 'subagent');
      assert.equal(metadata?.childID, childID);
      assert.ok(report.data.inboxID);
      assert.deepEqual(stream.select(root, 'inbox.delivered').map(e => e.data.inboxID),
        overlap ? ['msg_parent', 'msg_fresh', report.data.inboxID] : ['msg_parent', report.data.inboxID]);
      assert.equal(stream.select(root, 'execution.started').length, 2);
      assert.equal(stream.select(childID, 'execution.succeeded').length, 1);
      const childRequests = model.requests().filter(r => r.parentSessionIdHeader === root);
      assert.deepEqual(childRequests.map(r => r.sessionIdHeader), [childID, childID]);
      assert.deepEqual(childRequests[1].toolResults, [{ toolCallId: 'child_shell', content: childID }]);
      assert.equal(model.requests().at(-1)?.sessionIdHeader, root);
    } finally {
      child.resolve();
      fresh.resolve();
      await stream.close();
    }
  });
}

await check('shared native history, shell identity, point fork, tip fork and refork', async ({ model, connect }) => {
  const first = await connect();
  const id = await first.create();
  model.scriptTurn([identityTool('shell_test')]);
  model.scriptTurn([text('reply')]);
  await first.prompt(id, 'initial');
  await first.idle(id);
  assert.deepEqual(model.requests()[1].toolResults, [{ toolCallId: 'shell_test', content: id }]);
  model.scriptTurn([text(summary)]);
  await first.api('/session/' + id + '/compact', { id: 'msg_compact' });
  await first.idle(id);
  const original = await first.history(id);

  const external = await connect();
  assert.equal(external.generation, first.generation);
  model.scriptTurn([text('native')]);
  await external.prompt(id, 'external');
  await external.idle(id);

  const server = await connect();
  assert.equal(server.generation, first.generation);
  const rows = await server.history(id);
  assert.deepEqual(rows.slice(0, original.length), original);
  assert.deepEqual(rows.map(r => r.type), [
    'user', 'assistant', 'assistant', 'idle', 'compaction', 'idle', 'user', 'assistant', 'idle',
  ]);
  assert.equal(rows[6].text, 'external');
  assert.equal((await server.request('/session/' + id + '/fork', { before: 'msg_missing' })).status, 404);
  const fork = async (source: string, history: Message[], before?: string) => {
    const child = await server.api<{ id: string }>('/session/' + source + '/fork', before ? { before } : {});
    const copied = await server.history(child.id);
    const index = before ? history.findIndex(r => r.id === before) : history.length;
    assert.ok(index > 0);
    const prefix = history.slice(0, index);
    assert.deepEqual(copied.map(r => r.type), prefix.map(r => r.type));
    assert.ok(copied.every(r => !history.some(p => p.id === r.id)));
    return { id: child.id, copied };
  };
  await fork(id, rows, 'msg_compact');
  await fork(id, rows, 'msg_external');
  const full = await fork(id, rows);
  await fork(full.id, full.copied, full.copied[4].id);
});

for (const cancel of [false, true]) {
  await check(`interrupt, ${cancel ? 'cancel' : 'retain'} pending steer`, async ({ model, connect }) => {
    const server = await connect();
    const id = await server.create();
    const path = '/session/' + id;
    const held = model.scriptHeldTurn([text('unused')]);
    await server.prompt(id, 'inflight');
    await deadline(held.requested, 'held prompt');
    await server.prompt(id, 'stale');
    assert.deepEqual(await server.interrupt(id), { interrupted: true });
    held.release();
    await server.idle(id);
    const inbox = await server.api<{ id: string; sessionID: string }[]>(path + '/inbox');
    assert.deepEqual(inbox.map(i => [i.sessionID, i.id]), [[id, 'msg_stale']]);
    if (cancel) {
      assert.equal((await server.request(path + '/inbox/msg_stale', undefined, 'DELETE')).status, 204);
      assert.deepEqual(await server.api(path + '/inbox'), []);
    }
    model.scriptTurn([text('ok')]);
    await server.prompt(id, 'fresh');
    await server.idle(id);
    const expected = cancel ? ['inflight', 'fresh'] : ['inflight', 'stale', 'fresh'];
    assert.deepEqual(model.requests().map(r => r.userTexts), [['inflight'], expected]);
  });
}

await check('CLI starts first, clients attach and disconnect during a live turn', async ({ model, connect, cli }) => {
  const native = JSON.parse(await cli('api', 'get', '/api/info'));
  const first = await connect();
  assert.equal(first.pid, native.pid);
  const id = await first.create();
  const stream = await subscribe(first);
  const held = model.scriptHeldTurn([text('original')]);
  const followup = model.scriptHeldTurn([text('fresh')]);
  try {
    await first.prompt(id, 'original');
    await deadline(held.requested, 'first request');
    const second = await connect();
    assert.equal(second.generation, first.generation);
    assert.equal(second.pid, first.pid);
    const active = JSON.parse(await cli('api', 'get', '/api/session/active'));
    assert.equal(active.data[id].type, 'running');
    held.release();
    await stream.completed(id, 1);
    assert.deepEqual(model.requests().map(r => r.userTexts), [['original']]);
    await second.prompt(id, 'fresh');
    await deadline(followup.requested, 'followup request');
  } finally {
    await stream.close();
  }
  const third = await connect();
  assert.equal(third.generation, first.generation);
  followup.release();
  await third.idle(id);
  assert.deepEqual(model.requests().map(r => r.userTexts), [['original'], ['original', 'fresh']]);
});

for (const steer of [false, true]) {
  await check(`shared service SIGKILL ${steer ? 'with' : 'without'} pending steer`, async ({ model, connect }) => {
    const first = await connect();
    const id = await first.create();
    const stream = await subscribe(first);
    const held = model.scriptHeldTurn([text('unused')]);
    const recovered = model.scriptHeldTurn([text('recovered')]);
    await first.prompt(id, 'inflight');
    await deadline(held.requested, 'first request');
    if (steer) await first.prompt(id, 'pending');
    await deadline(stream.until(e => e.type === 'session.inbox.delivered' && e.data.inboxID === 'msg_inflight'), 'delivery');
    const lost = stream.disconnected();
    await first.crash();
    await deadline(lost, 'old event stream termination');
    held.release();
    const next = await connect();
    assert.notEqual(next.generation, first.generation);
    const request = await deadline(recovered.requested, 'native recovery');
    assert.equal(request.sessionIdHeader, id);
    assert.equal(request.userTexts[0], 'inflight');
    assert.match(request.userTexts[1], /server restarted/);
    assert.deepEqual(request.userTexts.slice(2), steer ? ['pending'] : []);
    recovered.release();
    await next.idle(id);
    assert.deepEqual(await next.api('/session/' + id + '/inbox'), []);
    const rows = await next.history(id);
    const expected = steer ? ['msg_inflight', 'msg_pending'] : ['msg_inflight'];
    assert.deepEqual(rows.filter(r => r.type === 'user').map(r => r.id), expected);
    assert.equal(rows.filter(r => r.type === 'assistant').length, 1);
    assert.equal(model.requests().length, 2);
    const freshStream = await subscribe(next);
    try {
      model.scriptTurn([text('fresh')]);
      await next.prompt(id, 'fresh');
      await freshStream.completed(id, 1);
      assert.deepEqual(freshStream.select(id, 'inbox.delivered').map(e => e.data.inboxID), ['msg_fresh']);
      assert.equal(model.requests().length, 3);
      assert.equal(model.requests()[2].lastUserText, 'fresh');
    } finally {
      await freshStream.close();
    }
  });
}

await check('an explicit interrupt survives a service restart', async ({ model, connect }) => {
  const first = await connect();
  const stopped = await first.create();
  const control = await first.create();
  const interrupted = model.scriptHeldTurn([text('unused')]);
  await first.prompt(stopped, 'stopped');
  await deadline(interrupted.requested, 'interruptible prompt');
  assert.deepEqual(await first.interrupt(stopped), { interrupted: true });
  interrupted.release();
  await first.idle(stopped);

  const active = model.scriptHeldTurn([text('unused')]);
  const recovered = model.scriptHeldTurn([text('recovered')]);
  await first.prompt(control, 'control');
  await deadline(active.requested, 'control request');
  await first.crash();
  active.release();
  const next = await connect();
  assert.equal((await deadline(recovered.requested, 'control restart')).sessionIdHeader, control);
  recovered.release();
  await next.idle(control);
  await next.idle(stopped);
  assert.deepEqual(model.requests().map(r => r.sessionIdHeader), [stopped, control, control]);
});
