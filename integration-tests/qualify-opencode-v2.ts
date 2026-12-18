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

type Mode = 'foreground' | 'service';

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
  const servers = new Set<() => Promise<void>>();
  async function start(mode: Mode = 'foreground', database = 'shared.db') {
    const password = crypto.randomUUID();
    if (mode === 'service') {
      const directory = join(home, 'config', 'opencode');
      await mkdir(directory, { recursive: true });
      await Bun.write(join(directory, 'service.json'), JSON.stringify({ password }), { mode: 0o600 });
    }
    const child = Bun.spawn([
      binary, 'serve', '--hostname', '0.0.0.0', '--port', '0',
      mode === 'service' ? '--service' : '--stdio',
    ], {
      cwd: home,
      env: {
        PATH: process.env.PATH,
        HOME: home,
        XDG_CONFIG_HOME: join(home, 'config'),
        XDG_DATA_HOME: join(home, 'data'),
        XDG_CACHE_HOME: join(home, 'cache'),
        XDG_STATE_HOME: join(home, 'state'),
        OPENCODE_DB: join(home, database),
        OPENCODE_CONFIG_CONTENT: config,
        OPENCODE_PASSWORD: password,
        OPENCODE_DISABLE_MODELS_FETCH: '1',
        OPENCODE_DISABLE_AUTOUPDATE: '1',
      },
      stdin: 'pipe',
      stdout: 'pipe',
      stderr: 'ignore',
    });
    const ready = Promise.withResolvers<string>();
    const output = (async () => {
      let line = '';
      for await (const chunk of child.stdout.pipeThrough(new TextDecoderStream())) {
        line += chunk;
        const match = /(?:server listening on |"url":")http:\/\/[^:]+:(\d+)/.exec(line);
        if (match) ready.resolve(`http://127.0.0.1:${match[1]}/api`);
        line = line.slice(line.lastIndexOf('\n') + 1);
      }
      ready.reject(new Error(`${mode} exited before readiness`));
    })();
    const close = async (signal: 'SIGKILL' | 'SIGTERM' = 'SIGTERM') => {
      servers.delete(close);
      child.kill(signal);
      await child.exited;
      await output;
    };
    servers.add(close);
    const base = await deadline(ready.promise, 'server startup');
    const request = (path: string, body?: object, method = body ? 'POST' : 'GET') => fetch(base + path, {
      method,
      headers: {
        authorization: `Basic ${btoa('opencode:' + password)}`,
        'content-type': 'application/json',
        'accept-encoding': 'identity',
      },
      body: body ? JSON.stringify(body) : undefined,
      signal: path === '/event' ? undefined : AbortSignal.timeout(20_000),
    });
    const api = async <T = unknown>(path: string, body?: object) => {
      const response = await request(path, body);
      assert.ok(response.ok, `${mode} ${path} returned ${response.status}`);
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
    return { api, request, close, create, prompt, idle, interrupt, history };
  }
  async function close() {
    model.stop();
    await Promise.all([...servers].map(stop => stop()));
    await rm(home, { recursive: true, force: true });
  }
  return { model, start, close };
}

type Fixture = Awaited<ReturnType<typeof fixture>>;
type Server = Awaited<ReturnType<Fixture['start']>>;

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
  return { select, until, completed, close: () => reader.cancel() };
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

await check('interleaved sessions, two steers, auto and manual compaction', async ({ model, start }) => {
  const server = await start();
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

for (const overlap of [false, true]) {
  await check(overlap ? 'child report joins a newer prompt' : 'child report wakes idle parent', async ({ model, start }) => {
    const server = await start();
    const stream = await subscribe(server);
    const child = Promise.withResolvers<void>();
    const fresh = Promise.withResolvers<void>();
    const requested = Promise.withResolvers<void>();
    try {
      const root = await server.create();
      model.scriptTurn([tool('delegate', 'subagent', { agent: 'general', description: 'Exercise', prompt: 'child' })]);
      for (let i = 0; i < (overlap ? 4 : 3); i++) {
        model.scriptTurn(async r => {
          if (r.sessionIdHeader !== root) await child.promise;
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
      assert.deepEqual(model.requests().filter(r => r.parentSessionIdHeader === root).map(r => r.sessionIdHeader), [childID]);
      assert.equal(model.requests().at(-1)?.sessionIdHeader, root);
    } finally {
      child.resolve();
      fresh.resolve();
      await stream.close();
    }
  });
}

await check('shared native history, shell identity, point fork, tip fork and refork', async ({ model, start }) => {
  const first = await start();
  const id = await first.create();
  model.scriptTurn([tool('shell_test', 'shell', {
    command: 'printf "%s" "$OPENCODE_SESSION_ID"', description: 'Read fixture identity',
  })]);
  model.scriptTurn([text('reply')]);
  await first.prompt(id, 'initial');
  await first.idle(id);
  assert.deepEqual(model.requests()[1].toolResults, [{ toolCallId: 'shell_test', content: id }]);
  model.scriptTurn([text(summary)]);
  await first.api('/session/' + id + '/compact', { id: 'msg_compact' });
  await first.idle(id);
  const original = await first.history(id);
  await first.close();

  const external = await start();
  model.scriptTurn([text('native')]);
  await external.prompt(id, 'external');
  await external.idle(id);
  await external.close();

  const server = await start();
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

for (const action of ['interrupt', 'SIGKILL']) {
  for (const cancel of [false, true]) {
    await check(`${action}, ${cancel ? 'cancel' : 'retain'} pending steer`, async ({ model, start }) => {
      let server = await start();
      const id = await server.create();
      const path = '/session/' + id;
      const held = model.scriptHeldTurn([text('unused')]);
      await server.prompt(id, 'inflight');
      await deadline(held.requested, 'held prompt');
      await server.prompt(id, 'stale');
      if (action === 'interrupt') {
        assert.deepEqual(await server.interrupt(id), { interrupted: true });
      } else {
        await server.close('SIGKILL');
        server = await start();
      }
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
}

const repeats: string[] = [];
for (const scenario of ['separate database', 'interrupt', 'live', 'SIGKILL', 'SIGKILL with inbox cleanup']) {
  await check('service recovery, ' + scenario, async ({ model, start }) => {
    const separate = scenario === 'separate database';
    const database = separate ? 'control.db' : 'shared.db';
    const service = await start('service', database);
    const control = await service.create();
    const native = model.scriptHeldTurn([text('unused')]);
    await service.prompt(control, 'control');
    assert.equal((await deadline(native.requested, 'native control')).sessionIdHeader, control);

    const owner = await start();
    const id = await owner.create();
    const path = '/session/' + id;
    const held = model.scriptHeldTurn([text('held')]);
    await owner.prompt(id, 'original');
    assert.equal((await deadline(held.requested, 'first request')).sessionIdHeader, id);
    const live = separate || scenario === 'live';
    const cleanup = scenario === 'SIGKILL with inbox cleanup';
    if (cleanup) await owner.prompt(id, 'stale');
    if (scenario === 'interrupt') {
      assert.deepEqual(await owner.interrupt(id), { interrupted: true });
      held.release();
      await owner.idle(id);
    } else if (!live) {
      await owner.close('SIGKILL');
      held.release();
    }
    if (cleanup) {
      const replacement = await start();
      assert.deepEqual(await replacement.interrupt(id), { interrupted: false });
      assert.equal((await replacement.request(path + '/inbox/msg_stale', undefined, 'DELETE')).status, 204);
      assert.deepEqual(await replacement.api(path + '/inbox'), []);
    }
    await service.close('SIGKILL');
    native.release();
    const recovered = Promise.withResolvers<void>();
    for (let i = 0; i < 2; i++) {
      model.scriptTurn(r => {
        if (r.sessionIdHeader === control) recovered.resolve();
        if (r.sessionIdHeader === id) model.scriptTurn([text('ok')]);
        return [text('ok')];
      });
    }
    const next = await start('service', database);
    assert.equal((await next.request(path)).status, separate ? 404 : 200);
    await deadline(recovered.promise, 'managed service recovery of native control');
    await next.idle(control);
    if (!separate) await next.idle(id);
    const fresh = await next.create();
    await next.prompt(fresh, 'fresh');
    await next.idle(fresh);
    held.release();
    if (live) await owner.idle(id);
    const requests = (session: string) => model.requests().filter(r => r.sessionIdHeader === session);
    assert.equal(requests(control).length, 2);
    assert.match(requests(control)[1].lastUserText, /server restarted/);
    assert.equal(requests(fresh).length, 1);
    const owned = requests(id);
    assert.ok(owned.length === 1 || owned.length === 2);
    if (owned.length > 1) {
      assert.equal(owned[1].userTexts[0], 'original');
      assert.equal(owned[1].userTexts.includes('stale'), false);
      assert.match(owned[1].lastUserText, /server restarted/);
      repeats.push(scenario);
    }
    console.log(scenario, 'foreground model requests', owned.length);
  });
}

assert.deepEqual(repeats, [], 'Managed service repeated externally owned work without a new user prompt');
