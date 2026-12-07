import { afterEach, beforeEach, describe, expect, it, mock } from 'bun:test';
import { promises as fs } from 'fs';
import os from 'os';
import path from 'path';

import type { AgentRuntimeEvent } from '@garcon/server-agent-common/execution/runtime-events';
import { PiRpcRuntime } from '../pi-rpc-runtime.js';
import { testLogger, testModels, testPiConfig } from './test-fixtures.js';

// Unit coverage for the long-lived RPC runtime: spawn/ready handshake, reuse vs respawn,
// stop-as-kill, settle semantics, steering state machine, and generation fencing. The
// integration lane (tests/server/pi-*) covers the same behavior end to end against the real
// CLI; these tests pin the internal decisions that the wire protocol alone cannot show.

const originalSpawn = Bun.spawn;
const originalEnv = { ...process.env };
let tempRoot;

function createRuntime(options = {}) {
  return new PiRpcRuntime({
    config: testPiConfig,
    logger: testLogger,
    models: testModels,
    ...options,
  });
}

// A fake pi process speaking the RPC protocol. Commands get correlated responses driven by
// per-command handlers tests can reconfigure; events are pushed with pushEvent.
function createFakePiProcess(options = {}) {
  const encoder = new TextEncoder();
  let stdoutController;
  let stderrController;
  let resolveExited;
  let closed = false;
  const writes = [];
  const commands = [];
  const state = {
    sessionId: options.sessionId ?? 'pi-session-1',
    sessionFile: options.sessionFile
      ?? path.join(tempRoot, 'sessions', 'pi-session-1.jsonl'),
    modelProvider: options.modelProvider ?? 'github-copilot',
    modelId: options.modelId ?? 'gpt-5.4',
    modelReasoning: options.modelReasoning ?? true,
    thinkingLevelMap: options.thinkingLevelMap ?? { xhigh: 'xhigh' },
    thinkingLevel: options.thinkingLevel ?? 'off',
    steering: [],
  };
  const behavior = {
    getState: options.getStateBehavior ?? 'accept',
    prompt: options.promptBehavior ?? 'accept',
    promptDisposition: options.promptDisposition ?? 'started',
    setSteeringMode: options.setSteeringModeBehavior ?? 'accept',
    steer: options.steerBehavior ?? 'accept',
    steerDisposition: options.steerDisposition ?? 'queued',
    steerText: options.steerText,
    steerResponseDelayMs: options.steerResponseDelayMs ?? 0,
  };
  const signals = [];

  const stdout = new ReadableStream({
    start(controller) {
      stdoutController = controller;
    },
  });
  const stderr = new ReadableStream({
    start(controller) {
      stderrController = controller;
    },
  });

  const proc = {
    stdout,
    stderr,
    stdin: {
      writes,
      write(chunk) {
        writes.push(chunk);
        for (const line of chunk.split('\n')) {
          if (!line.trim()) continue;
          handleCommand(JSON.parse(line));
        }
      },
      async flush() {
        await Promise.resolve();
      },
      end() {},
    },
    killed: false,
    exited: new Promise((resolve) => {
      resolveExited = resolve;
    }),
    close(exitCode = 0) {
      if (closed) return;
      closed = true;
      try {
        stdoutController.close();
        stderrController.close();
      } catch {
        // Already closed.
      }
      resolveExited(exitCode);
    },
    kill(signal = 'SIGTERM') {
      this.killed = true;
      signals.push(signal);
      if (options.killDelayMs) {
        setTimeout(() => this.close(signal === 'SIGKILL' ? 137 : 143), options.killDelayMs);
      } else {
        this.close(signal === 'SIGKILL' ? 137 : 143);
      }
    },
  };

  function closeProc(exitCode = 0) {
    proc.close(exitCode);
  }

  function respond(id, body, delayMs = 0) {
    setTimeout(() => {
      if (closed) return;
      const events = body.command === 'get_state' ? options.getStateEvents ?? [] : [];
      stdoutController.enqueue(encoder.encode(
        [{ id, ...body }, ...events].map(row => JSON.stringify(row) + '\n').join(''),
      ));
    }, delayMs);
  }

  function handleCommand(command) {
    commands.push(command);
    if (typeof command.id !== 'string') return;
    switch (command.type) {
      case 'set_steering_mode':
        if (behavior.setSteeringMode === 'hold') return;
        respond(command.id, { type: 'response', command: 'set_steering_mode', success: true });
        return;
      case 'get_state':
        if (behavior.getState === 'hold') return;
        respond(command.id, {
          type: 'response',
          command: 'get_state',
          success: true,
          data: {
            sessionId: state.sessionId,
            sessionFile: state.sessionFile,
            steeringMode: 'all',
            thinkingLevel: state.thinkingLevel,
            model: {
              provider: state.modelProvider,
              id: state.modelId,
              reasoning: state.modelReasoning,
              thinkingLevelMap: state.thinkingLevelMap,
            },
          },
        });
        return;
      case 'prompt':
        if (behavior.prompt === 'hold') return;
        if (behavior.prompt === 'reject') {
          respond(command.id, {
            type: 'response',
            command: 'prompt',
            success: false,
            error: 'scripted prompt rejection',
          });
          return;
        }
        respond(command.id, { type: 'response', command: 'prompt', success: true,
          data: { disposition: behavior.promptDisposition } });
        return;
      case 'steer':
        if (behavior.steer === 'reject') {
          respond(command.id, {
            type: 'response',
            command: 'steer',
            success: false,
            error: 'Extension command "/x" cannot be queued as steering',
          });
          return;
        }
        if (behavior.steerDisposition !== 'handled') state.steering.push(behavior.steerText ?? command.message);
        stdoutController.enqueue(encoder.encode(`${JSON.stringify({
          type: 'queue_update',
          steering: [...state.steering],
          followUp: [],
        })}\n`));
        if (behavior.steer === 'exit') {
          setTimeout(() => closeProc(7), 0);
          return;
        }
        if (behavior.steer === 'hold') return;
        respond(
          command.id,
          { type: 'response', command: 'steer', success: true,
            data: { disposition: behavior.steerDisposition } },
          behavior.steerResponseDelayMs,
        );
        return;
      case 'abort':
        respond(command.id, { type: 'response', command: 'abort', success: true });
        return;
      default:
        respond(command.id, { type: 'response', command: command.type, success: true });
    }
  }

  return {
    proc,
    writes,
    commands,
    signals,
    state,
    behavior,
    pushEvent(event) {
      if (closed) return;
      stdoutController.enqueue(encoder.encode(`${JSON.stringify(event)}\n`));
    },
    pushRaw(line) {
      if (closed) return;
      stdoutController.enqueue(encoder.encode(`${line}\n`));
    },
    pushStderr(text) {
      if (closed) return;
      stderrController.enqueue(encoder.encode(text));
    },
    close: closeProc,
  };
}

let fakes;
let spawnMock;

function baseStartRequest(overrides = {}) {
  return {
    command: 'hello',
    chatId: 'chat-1',
    projectPath: path.join(tempRoot, 'project'),
    model: 'github-copilot/gpt-5.4',
    permissionMode: 'default',
    thinkingMode: 'none',
    operation: { runId: 'run-default', publish() {} },
    ...overrides,
  };
}

function baseResumeRequest(overrides = {}) {
  return {
    ...baseStartRequest({ chatId: 'chat-2', command: 'continue' }),
    agentSessionId: 'pi-session-1',
    nativePath: path.join(tempRoot, 'sessions', 'pi-session-1.jsonl'),
    ...overrides,
  };
}

// Keeps the published transcript events apart from the run's steerability, which the
// steerability case asserts.
function collectOperation(runId: string) {
  const events: AgentRuntimeEvent[] = [];
  const steerable: AgentRuntimeEvent[] = [];
  return {
    events,
    steerable,
    operation: {
      runId,
      publish(event: AgentRuntimeEvent) {
        (event.type === 'steerable' ? steerable : events).push(event);
      },
    },
  };
}

async function settleIo() {
  for (let index = 0; index < 10; index += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 5));
}

async function waitForActive(runtime, agentSessionId = 'pi-session-1') {
  const deadline = Date.now() + 1_000;
  while (Date.now() < deadline) {
    const target = runtime.captureSteerTarget(agentSessionId);
    if (target) return target;
    await new Promise((resolve) => setTimeout(resolve, 1));
  }
  throw new Error(`Pi session ${agentSessionId} did not become active`);
}

async function waitForCommand(fake, type) {
  const deadline = Date.now() + 1_000;
  while (Date.now() < deadline) {
    const command = fake.commands.find((candidate) => candidate.type === type);
    if (command) return command;
    await new Promise((resolve) => setTimeout(resolve, 1));
  }
  throw new Error(`Pi command ${type} was not written`);
}

async function waitForSpawn() {
  const deadline = Date.now() + 1_000;
  while (Date.now() < deadline) {
    if (fakes[0]) return fakes[0];
    await new Promise((resolve) => setTimeout(resolve, 1));
  }
  throw new Error('Pi process was not spawned');
}

describe('PiRpcRuntime', () => {
  beforeEach(async () => {
    tempRoot = await fs.mkdtemp(path.join(os.tmpdir(), 'garcon-pi-rpc-'));
    await fs.mkdir(path.join(tempRoot, 'project'), { recursive: true });
    await fs.mkdir(path.join(tempRoot, 'sessions'), { recursive: true });
    process.env.PI_CODING_AGENT_SESSION_DIR = path.join(tempRoot, 'sessions');
    process.env.PI_CODING_AGENT_DIR = path.join(tempRoot, 'agent');
    fakes = [];
    spawnOptions = [];
    spawnMock = mock(() => {
      const fake = createFakePiProcess(spawnOptions.shift() ?? {});
      fakes.push(fake);
      return fake.proc;
    });
    Bun.spawn = spawnMock;
  });

  afterEach(async () => {
    Bun.spawn = originalSpawn;
    process.env = { ...originalEnv };
    await fs.rm(tempRoot, { force: true, recursive: true });
  });

  let spawnOptions = [];

  it('starts a session with RPC args, readiness handshake, and no --session flag', async () => {
    const runtime = createRuntime();
    const published = collectOperation('run-start');
    const onSessionActivated = mock(() => {});
    const started = await runtime.startSession(baseStartRequest({
      operation: published.operation,
      onSessionActivated,
    }));

    expect(started.agentSessionId).toBe('pi-session-1');
    expect(started.nativePath).toBe(path.join(tempRoot, 'sessions', 'pi-session-1.jsonl'));
    expect(spawnMock).toHaveBeenCalledTimes(1);
    const args = spawnMock.mock.calls[0][0];
    expect(args).toEqual(expect.arrayContaining(['--mode', 'rpc']));
    expect(args).toEqual(expect.arrayContaining(['--model', 'github-copilot/gpt-5.4']));
    expect(args).toEqual(expect.arrayContaining(['--thinking', 'off']));
    expect(args).not.toContain('--session');
    expect(onSessionActivated).toHaveBeenCalledWith(started);

    const fake = fakes[0];
    expect(fake.commands.map((command) => command.type)).toEqual([
      'set_steering_mode',
      'get_state',
      'prompt',
    ]);
    expect(fake.commands[0].mode).toBe('all');
    const prompt = fake.commands.find((command) => command.type === 'prompt');
    expect(prompt.message).toBe('hello');

    await waitForActive(runtime);
    fake.pushEvent({ type: 'agent_settled' });
    await settleIo();
    expect(published.events).toEqual([{
      type: 'run-ended',
      runId: 'run-start',
      outcome: 'finished',
    }]);
    await runtime.shutdown();
  });

  it('scrubs nested Pi session environment and preserves extension configuration', async () => {
    process.env.PI_SESSION_FILE = '/home/someone/session.jsonl';
    process.env.PI_SESSION_ID = 'outer-session';
    process.env.PI_CODING_AGENT_SESSION_DIR = path.join(tempRoot, 'sessions');
    process.env.PI_MODELS_DEV_OVERRIDE_PROVIDERS = 'all';
    const runtime = createRuntime();
    await runtime.startSession(baseStartRequest());

    const env = spawnMock.mock.calls[0][1].env;
    expect(env.PI_SESSION_FILE).toBeUndefined();
    expect(env.PI_SESSION_ID).toBeUndefined();
    expect(env.PI_CODING_AGENT_SESSION_DIR).toBeUndefined();
    expect(env.PI_OFFLINE).toBe('1');
    expect(env.PI_SKIP_VERSION_CHECK).toBe('1');
    expect(env.PI_TELEMETRY).toBe('0');
    expect(env.PI_MODELS_DEV_OVERRIDE_PROVIDERS).toBe('all');
    await runtime.shutdown();
  });

  it('rejects startSession when the resolved model differs from the requested one', async () => {
    spawnOptions.push({ modelId: 'other-model' });
    const runtime = createRuntime();
    await expect(runtime.startSession(baseStartRequest())).rejects.toThrow(
      /resolved model/,
    );
    await runtime.shutdown();
  });

  it('accepts a requested thinking level that Pi clamps for the resolved model', async () => {
    spawnOptions.push({
      modelProvider: 'fireworks',
      modelId: 'accounts/fireworks/models/kimi-k3',
      thinkingLevel: 'minimal',
      thinkingLevelMap: { off: null, minimal: 'low' },
    });
    const runtime = createRuntime();
    const started = await runtime.startSession(baseStartRequest({
      model: 'fireworks/accounts/fireworks/models/kimi-k3',
      thinkingMode: 'none',
    }));

    expect(started.agentSessionId).toBe('pi-session-1');
    fakes[0].pushEvent({ type: 'agent_settled' });
    await settleIo();
    await runtime.shutdown();
  });

  it('rejects startSession when the process exits before readiness', async () => {
    const runtime = createRuntime();
    const onSessionActivated = mock(() => {});
    spawnOptions.push({ setSteeringModeBehavior: 'hold' });
    const exited = runtime.startSession(baseStartRequest({ onSessionActivated }));
    (await waitForSpawn()).close(1);
    await expect(exited).rejects.toBeDefined();

    spawnOptions.push({ getStateEvents: [{ type: 'agent_start' }] });
    await expect(runtime.startSession(baseStartRequest({ onSessionActivated })))
      .rejects.toThrow('Pi session retired during startup');
    expect(onSessionActivated).not.toHaveBeenCalled();
    expect(fakes[1].commands.some(command => command.type === 'prompt')).toBe(false);
    await runtime.shutdown();
  });

  it('returns initial session identity before prompt preflight completes', async () => {
    spawnOptions.push({ promptBehavior: 'hold' });
    const runtime = createRuntime();
    const published = collectOperation('run-start');

    const started = await runtime.startSession(baseStartRequest({ operation: published.operation }));

    expect(started.agentSessionId).toBe('pi-session-1');
    expect(runtime.isRunning(started.agentSessionId)).toBe(true);
    expect(runtime.captureSteerTarget(started.agentSessionId)).toBeNull();
    expect(runtime.abort(started.agentSessionId)).toBe(true);
    await settleIo();
    expect(fakes[0].proc.killed).toBe(true);
    expect(published.events).toEqual([{
      type: 'run-ended',
      runId: 'run-start',
      outcome: 'finished',
    }]);
    await runtime.shutdown();
  });

  it('reports an initial prompt rejection after session identity is returned', async () => {
    spawnOptions.push({ promptBehavior: 'reject' });
    const runtime = createRuntime();
    const published = collectOperation('run-start');

    const started = await runtime.startSession(baseStartRequest({ operation: published.operation }));
    expect(started.agentSessionId).toBe('pi-session-1');
    await settleIo();

    expect(published.events).toEqual([{
      type: 'run-ended',
      runId: 'run-start',
      outcome: 'failed',
      error: {
        code: 'PROVIDER_FAILURE',
        message: expect.stringContaining('scripted prompt rejection'),
      },
    }]);
    expect(fakes[0].proc.killed).toBe(true);
    await runtime.shutdown();
  });

  it('binds a fast prompt in wire order without consuming an earlier settlement', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    spawnOptions.push({ promptBehavior: 'hold' });
    const runtime = createRuntime();
    const published = collectOperation('fast-prompt');
    const turn = runtime.runTurn(baseResumeRequest({ operation: published.operation }));
    const command = await waitForCommand(await waitForSpawn(), 'prompt');
    fakes[0].pushEvent({ type: 'agent_settled' });
    await settleIo();
    expect(published.events).toEqual([]);
    fakes[0].pushRaw([
      { type: 'response', command: 'prompt', id: command.id, success: true, data: { disposition: 'started' } },
      { type: 'agent_start' },
      { type: 'message_end', message: { role: 'assistant', content: [{ type: 'text', text: 'final' }], stopReason: 'stop' } },
      { type: 'message_end', message: { role: 'system', content: [] } },
      { type: 'agent_settled' },
    ].map((event) => JSON.stringify(event)).join('\n'));
    await turn;
    expect(published.events.at(-1)).toMatchObject({ type: 'run-ended', outcome: 'finished', finalResponse: { text: 'final' } });
    expect(fakes[0].proc.killed).toBe(false);
    await runtime.shutdown();
  });

  for (const independent of ['none', 'running', 'settled']) {
    it(`settles a handled prompt with independent work ${independent}`, async () => {
      await fs.writeFile(baseResumeRequest().nativePath, '');
      spawnOptions.push({ promptBehavior: 'hold' });
      const runtime = createRuntime();
      const published = collectOperation('handled-prompt');
      const turn = runtime.runTurn(baseResumeRequest({ operation: published.operation }));
      const command = await waitForCommand(await waitForSpawn(), 'prompt');
      if (independent !== 'none') fakes[0].pushEvent({ type: 'agent_start' });
      if (independent === 'settled') fakes[0].pushEvent({ type: 'agent_settled' });
      await settleIo();
      expect(published.events).toEqual([]);
      fakes[0].pushEvent({ type: 'response', command: 'prompt', id: command.id,
        success: true, data: { disposition: 'handled' } });
      await settleIo();
      if (independent === 'running') {
        expect(published.events).toEqual([]);
        expect(runtime.isRunning('pi-session-1')).toBe(true);
        fakes[0].pushEvent({ type: 'agent_settled' });
      }
      await turn;
      expect(published.events).toEqual([{ type: 'run-ended', runId: 'handled-prompt', outcome: 'finished' }]);
      expect(fakes[0].proc.killed).toBe(false);
      await runtime.shutdown();
    });
  }

  it('reuses a handled-only initial session before Pi writes its first conversation', async () => {
    spawnOptions.push({ promptDisposition: 'handled' });
    const runtime = createRuntime();
    const started = await runtime.startSession(baseStartRequest());
    await settleIo();
    expect(runtime.isRunning(started.agentSessionId)).toBe(false);
    fakes[0].behavior.promptDisposition = 'started';
    const next = runtime.runTurn(baseResumeRequest({ agentSessionId: started.agentSessionId }));
    await waitForActive(runtime);
    expect(spawnMock).toHaveBeenCalledTimes(1);
    fakes[0].pushEvent({ type: 'agent_settled' });
    await next;
    await runtime.shutdown();
  });

  it('retires unowned extension work that starts after a handled prompt completes', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    spawnOptions.push({ promptDisposition: 'handled' });
    const runtime = createRuntime();
    await runtime.runTurn(baseResumeRequest());
    fakes[0].pushEvent({ type: 'agent_start' });
    await settleIo();
    expect(fakes[0].proc.killed).toBe(true);
    const next = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);
    expect(spawnMock).toHaveBeenCalledTimes(2);
    fakes[1].pushEvent({ type: 'agent_settled' });
    await next;
    await runtime.shutdown();
  });

  it.each(['steering', 'followUp'])('retires %s input queued after a handled prompt completes', async (queue) => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    spawnOptions.push({ promptDisposition: 'handled' });
    const runtime = createRuntime();
    await runtime.runTurn(baseResumeRequest());
    fakes[0].pushEvent({ type: 'queue_update', steering: [], followUp: [], [queue]: ['unowned input'] });
    await settleIo();
    expect(fakes[0].proc.killed).toBe(true);
    await runtime.shutdown();
  });

  it.each(['queued', 'invalid', undefined, 'concurrent-started'])('fails and retires an invalid prompt acceptance: %s', async (disposition) => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    spawnOptions.push({ promptBehavior: 'hold' });
    const runtime = createRuntime();
    const published = collectOperation('invalid-prompt');
    const turn = runtime.runTurn(baseResumeRequest({ operation: published.operation }));
    const failure = turn.catch((error) => error);
    const command = await waitForCommand(await waitForSpawn(), 'prompt');
    if (disposition === 'concurrent-started') fakes[0].pushEvent({ type: 'agent_start' });
    fakes[0].pushRaw([
      { type: 'response', command: 'prompt', id: command.id, success: true,
        data: { disposition: disposition === 'concurrent-started' ? 'started' : disposition } },
      { type: 'agent_settled' },
    ].map((event) => JSON.stringify(event)).join('\n'));
    expect(await failure).toBeInstanceOf(Error);
    expect(published.events).toEqual([expect.objectContaining({ type: 'run-ended', outcome: 'failed' })]);
    expect(fakes[0].proc.killed).toBe(true);
    await runtime.shutdown();
  });

  it('kills a process whose readiness handshake is still pending during shutdown', async () => {
    spawnOptions.push({ setSteeringModeBehavior: 'hold' });
    const runtime = createRuntime();
    const starting = runtime.startSession(baseStartRequest());
    while (fakes.length === 0) await new Promise((resolve) => setTimeout(resolve, 1));
    await waitForCommand(fakes[0], 'set_steering_mode');

    await runtime.shutdown();

    await expect(starting).rejects.toBeDefined();
    expect(fakes[0].proc.killed).toBe(true);
    expect(runtime.getRunningSessions()).toEqual([]);
  });

  it('reuses a warm session for matching turns and respawns on model drift', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();

    const firstTurn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);
    const firstStartedAt = runtime.getRunningSessions()[0].startedAt;
    fakes[0].pushEvent({ type: 'agent_settled' });
    await firstTurn;

    await new Promise((resolve) => setTimeout(resolve, 5));
    const secondTurn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);
    const secondStartedAt = runtime.getRunningSessions()[0].startedAt;
    expect(new Date(secondStartedAt).getTime()).toBeGreaterThan(new Date(firstStartedAt).getTime());
    fakes[0].pushEvent({ type: 'agent_settled' });
    await secondTurn;
    expect(spawnMock).toHaveBeenCalledTimes(1);
    // Steering mode is part of every readiness handshake, including the single spawn.
    expect(fakes[0].commands.filter((command) => command.type === 'set_steering_mode'))
      .toHaveLength(1);

    const movedProject = path.join(tempRoot, 'moved-project');
    const movedTurn = runtime.runTurn(baseResumeRequest({ projectPath: movedProject }));
    await waitForActive(runtime);
    fakes[0].pushEvent({ type: 'agent_settled' });
    await movedTurn;
    expect(spawnMock).toHaveBeenCalledTimes(1);

    spawnOptions.push({ modelId: 'gpt-9' });
    const driftTurn = runtime.runTurn(baseResumeRequest({ model: 'github-copilot/gpt-9' }));
    await waitForActive(runtime);
    expect(spawnMock).toHaveBeenCalledTimes(2);
    expect(fakes[1].commands.filter((command) => command.type === 'set_steering_mode'))
      .toHaveLength(1);
    fakes[1].pushEvent({ type: 'agent_settled' });
    await driftTurn;
    await runtime.shutdown();
  });

  it('serializes turn launch and never starts two processes for one session concurrently', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();

    const first = runtime.runTurn(baseResumeRequest());
    await expect(runtime.runTurn(baseResumeRequest())).rejects.toThrow(/already starting a turn/);
    await waitForActive(runtime);
    expect(spawnMock).toHaveBeenCalledTimes(1);
    fakes[0].pushEvent({ type: 'agent_settled' });
    await first;
    await runtime.shutdown();
  });

  it('awaits old-process exit and fences its buffered events before a drift respawn', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    spawnOptions.push({ killDelayMs: 30 });
    const runtime = createRuntime();
    const firstPublished = collectOperation('run-first');
    const first = runtime.runTurn(baseResumeRequest({ operation: firstPublished.operation }));
    await waitForActive(runtime);
    fakes[0].pushEvent({ type: 'agent_settled' });
    await first;
    expect(firstPublished.events).toHaveLength(1);

    spawnOptions.push({ modelId: 'gpt-9' });
    const driftPublished = collectOperation('run-drift');
    const drift = runtime.runTurn(baseResumeRequest({
      model: 'github-copilot/gpt-9',
      operation: driftPublished.operation,
    }));
    await settleIo();
    expect(fakes[0].signals).toEqual(['SIGTERM']);
    expect(spawnMock).toHaveBeenCalledTimes(1);

    // Output buffered after retirement belongs to the old generation and is ignored.
    fakes[0].pushEvent({ type: 'agent_settled' });
    await waitForActive(runtime);
    expect(spawnMock).toHaveBeenCalledTimes(2);
    expect(firstPublished.events).toHaveLength(1);
    expect(driftPublished.events).toEqual([]);
    fakes[1].pushEvent({ type: 'agent_settled' });
    await drift;
    expect(driftPublished.events).toEqual([{
      type: 'run-ended',
      runId: 'run-drift',
      outcome: 'finished',
    }]);
    await runtime.shutdown();
  });

  it.each(['idle', 'active'])('releases an %s session without retiring a sibling or replacement', async (phase) => {
    const runtime = createRuntime();
    await fs.writeFile(baseResumeRequest().nativePath, 'native history');
    const turn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);
    if (phase === 'idle') {
      fakes[0].pushEvent({ type: 'agent_settled' });
      await turn;
    }
    spawnOptions.push({ sessionId: 'pi-sibling' });
    await runtime.startSession(baseStartRequest({ chatId: 'sibling-chat' }));
    await waitForActive(runtime, 'pi-sibling');

    try {
      await runtime.releaseSession('different-chat', 'pi-session-1');
      await runtime.releaseSession('chat-2', null);
      expect(fakes[0].proc.killed).toBe(false);
      await runtime.releaseSession('chat-2', 'pi-session-1');
      await turn;
      expect(fakes[0].signals).toEqual(['SIGTERM']);
      expect(fakes[1].proc.killed).toBe(false);
      expect(runtime.isRunning('pi-sibling')).toBe(true);
      expect(await fs.readFile(baseResumeRequest().nativePath, 'utf8')).toBe('native history');

      spawnOptions.push({ sessionId: 'pi-replacement' });
      await runtime.startSession(baseStartRequest({ chatId: 'chat-2' }));
      await waitForActive(runtime, 'pi-replacement');
      await runtime.releaseSession('chat-2', 'pi-session-1');
      expect(fakes[2].proc.killed).toBe(false);
    } finally {
      await runtime.shutdown();
    }
  });

  it('awaits a session retirement already requested by Stop', async () => {
    const runtime = createRuntime();
    spawnOptions.push({ killDelayMs: 30 });
    await runtime.startSession(baseStartRequest());
    await waitForActive(runtime);
    expect(runtime.abort('pi-session-1')).toBe(true);
    let exited = false;
    void fakes[0].proc.exited.then(() => { exited = true; });
    await runtime.releaseSession('chat-1', 'pi-session-1');
    expect(exited).toBe(true);
    expect(fakes[0].signals).toEqual(['SIGTERM']);
    await runtime.shutdown();
  });

  it('keeps active sessions through purge ticks and awaits an idle-purge tombstone', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    spawnOptions.push({ killDelayMs: 30 });
    const runtime = createRuntime({ idlePurgeTiming: { intervalMs: 1, maxIdleMs: 0 } });
    const first = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);
    runtime.startPurgeTimer();
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(fakes[0].proc.killed).toBe(false);

    fakes[0].pushEvent({ type: 'agent_settled' });
    await first;
    while (!fakes[0].proc.killed) await new Promise((resolve) => setTimeout(resolve, 1));

    const next = runtime.runTurn(baseResumeRequest());
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(spawnMock).toHaveBeenCalledTimes(1);
    await waitForActive(runtime);
    expect(spawnMock).toHaveBeenCalledTimes(2);
    fakes[1].pushEvent({ type: 'agent_settled' });
    await next;
    await runtime.shutdown();
  });

  it('verifies thinking identity and respawns when thinking changes', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    spawnOptions.push({ thinkingLevel: 'medium' });
    const runtime = createRuntime();
    await expect(runtime.runTurn(baseResumeRequest({ thinkingMode: 'high' }))).rejects.toThrow(
      /thinking level/,
    );

    spawnOptions.push({ thinkingLevel: 'high' });
    const turn = runtime.runTurn(baseResumeRequest({ thinkingMode: 'high' }));
    await waitForActive(runtime);
    expect(spawnMock.mock.calls[1][0]).toEqual(expect.arrayContaining(['--thinking', 'high']));
    fakes[1].pushEvent({ type: 'agent_settled' });
    await turn;

    spawnOptions.push({ thinkingLevel: 'xhigh' });
    const ultraTurn = runtime.runTurn(baseResumeRequest({ thinkingMode: 'ultra' }));
    await waitForActive(runtime);
    expect(spawnMock.mock.calls[2][0]).toEqual(expect.arrayContaining(['--thinking', 'xhigh']));
    fakes[2].pushEvent({ type: 'agent_settled' });
    await ultraTurn;
    await runtime.shutdown();
  });

  it('resumes only with an existing absolute session path, never a bare id', async () => {
    const runtime = createRuntime();
    const missing = baseResumeRequest({
      nativePath: path.join(tempRoot, 'sessions', 'missing.jsonl'),
      agentSessionId: 'missing-session',
    });
    await expect(runtime.runTurn(missing)).rejects.toThrow(/could not be resolved/);
    expect(spawnMock).not.toHaveBeenCalled();

    await fs.writeFile(baseResumeRequest().nativePath, '');
    const turn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);
    const args = spawnMock.mock.calls[0][0];
    const sessionFlagIndex = args.indexOf('--session');
    expect(sessionFlagIndex).toBeGreaterThanOrEqual(0);
    expect(args[sessionFlagIndex + 1]).toBe(baseResumeRequest().nativePath);
    fakes[0].pushEvent({ type: 'agent_settled' });
    await turn;
    await runtime.shutdown();
  });

  it('canonicalizes resume paths and rejects non-files before spawning', async () => {
    const realPath = baseResumeRequest().nativePath;
    const symlinkPath = path.join(tempRoot, 'sessions', 'linked-session.jsonl');
    await fs.writeFile(realPath, '');
    await fs.symlink(realPath, symlinkPath);
    const runtime = createRuntime();

    const turn = runtime.runTurn(baseResumeRequest({ nativePath: symlinkPath }));
    await waitForActive(runtime);
    const args = spawnMock.mock.calls[0][0];
    expect(args[args.indexOf('--session') + 1]).toBe(realPath);
    fakes[0].pushEvent({ type: 'agent_settled' });
    await turn;
    await runtime.shutdown();

    await fs.rm(realPath);
    await fs.mkdir(realPath);
    const invalidRuntime = createRuntime();
    await expect(invalidRuntime.runTurn(baseResumeRequest())).rejects.toThrow(
      /could not be resolved/,
    );
    expect(spawnMock).toHaveBeenCalledTimes(1);
    await invalidRuntime.shutdown();
  });

  it('maps valid image data URLs to RPC prompt images and rejects malformed attachments', async () => {
    const runtime = createRuntime();
    await runtime.startSession(baseStartRequest({
      images: [{
        name: 'screen.png',
        mimeType: 'image/png',
        data: 'data:image/png;base64,aW1hZ2U=',
      }],
    }));
    const prompt = fakes[0].commands.find((command) => command.type === 'prompt');
    expect(prompt.images).toEqual([{ type: 'image', data: 'aW1hZ2U=', mimeType: 'image/png' }]);
    fakes[0].pushEvent({ type: 'agent_settled' });
    await settleIo();
    await runtime.shutdown();

    const malformedRuntime = createRuntime();
    await expect(malformedRuntime.startSession(baseStartRequest({
      images: [{ name: 'notes.txt', mimeType: 'text/plain', data: 'not-a-data-url' }],
    }))).rejects.toThrow(/only base64 image data URLs/);
    expect(spawnMock).toHaveBeenCalledTimes(1);
    await malformedRuntime.shutdown();
  });

  it('fails the turn when the resumed identity does not match the registry', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    spawnOptions.push({ sessionId: 'some-other-session' });
    const runtime = createRuntime();
    await expect(runtime.runTurn(baseResumeRequest())).rejects.toThrow(
      /resumed session/,
    );
    await runtime.shutdown();
  });

  it('routes tool and assistant events and settles only on agent_settled', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const published = collectOperation('run-turn');
    const turn = runtime.runTurn(baseResumeRequest({ operation: published.operation }));
    await waitForActive(runtime);

    const fake = fakes[0];
    // Finalized message occurrences carry the rendered rows, tools included;
    // per-run tool execution events are progress-only.
    fake.pushEvent({
      type: 'message_end',
      message: {
        role: 'assistant',
        content: [{ type: 'toolCall', id: 'call-1', name: 'bash', arguments: { command: 'echo hi' } }],
        stopReason: 'toolUse',
        timestamp: 0,
      },
    });
    fake.pushEvent({
      type: 'tool_execution_start',
      toolCallId: 'call-1',
      toolName: 'bash',
      args: { command: 'echo hi' },
    });
    fake.pushEvent({
      type: 'tool_execution_end',
      toolCallId: 'call-1',
      result: { content: [{ type: 'text', text: 'hi' }] },
      isError: false,
      durationMs: 42,
    });
    fake.pushEvent({
      type: 'message_end',
      message: {
        role: 'toolResult',
        toolCallId: 'call-1',
        durationMs: 42,
        content: [{ type: 'text', text: 'hi' }],
        timestamp: 0,
      },
    });
    fake.pushEvent({
      type: 'message_end',
      message: {
        role: 'assistant',
        content: [{ type: 'text', text: 'done' }],
        stopReason: 'stop',
        timestamp: 0,
      },
    });
    await settleIo();
    expect(published.events.filter((event) => event.type === 'run-ended')).toEqual([]);

    // agent_end is a per-run event, not a terminal one.
    fake.pushEvent({ type: 'agent_end', messages: [] });
    await settleIo();
    expect(published.events.filter((event) => event.type === 'run-ended')).toEqual([]);

    fake.pushEvent({ type: 'agent_settled', aborted: false });
    await turn;
    expect(published.events.filter((event) => event.type === 'run-ended')).toEqual([{
      type: 'run-ended',
      runId: 'run-turn',
      outcome: 'finished',
      finalResponse: { type: 'text', text: 'done' },
    }]);
    expect(published.events.flatMap((event) => event.type === 'rows' ? event.rows : []))
      .toHaveLength(3);
    await runtime.shutdown();
  });

  it.each(['stop', 'toolUse', 'error', 'aborted'])('captures multipart finals only from a successful last assistant: %s', async (stopReason) => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const published = collectOperation('run-final');
    try {
      const turn = runtime.runTurn(baseResumeRequest({ operation: published.operation }));
      await waitForActive(runtime);
      const fake = fakes[0]!;
      fake.pushEvent({ type: 'message_end', message: { role: 'assistant', stopReason: 'stop',
        content: [{ type: 'text', text: 'Earlier progress.' }] } });
      fake.pushEvent({ type: 'message_end', message: { role: 'assistant', stopReason,
        content: [{ type: 'text', text: 'Final A.' }, { type: 'thinking', thinking: 'Private reasoning.' },
          { type: 'text', text: 'Final B.\r' }] } });
      fake.pushEvent({ type: 'agent_settled', aborted: stopReason === 'aborted' });
      await turn;
      const terminal = published.events.at(-1)!;
      expect(terminal).toMatchObject({ type: 'run-ended', outcome: stopReason === 'error' || stopReason === 'aborted' ? 'failed' : 'finished' });
      expect('finalResponse' in terminal ? terminal.finalResponse : undefined).toEqual(stopReason === 'stop'
        ? { type: 'text', text: 'Final A.\n\nFinal B.\r' } : undefined);
    } finally { await runtime.shutdown(); }
  });

  it('publishes successful live compactions through the active turn', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const published = collectOperation('run-compaction');
    const turn = runtime.runTurn(baseResumeRequest({ operation: published.operation }));
    await waitForActive(runtime);
    const fake = fakes[0];

    fake.pushEvent({
      type: 'compaction_end',
      reason: 'threshold',
      aborted: false,
      result: {
        summary: 'Threshold summary',
        tokensBefore: 96_000,
        estimatedTokensAfter: 18_000,
      },
    });
    fake.pushEvent({
      type: 'compaction_end',
      reason: 'overflow',
      aborted: false,
      result: { summary: 'Overflow summary', tokensBefore: 101_000 },
    });
    fake.pushEvent({
      type: 'compaction_end',
      reason: 'manual',
      aborted: false,
      result: { summary: 'Manual summary', tokensBefore: 42_000 },
    });
    fake.pushEvent({
      type: 'compaction_end',
      reason: 'threshold',
      aborted: true,
      result: { summary: 'Aborted', tokensBefore: 50_000 },
    });
    fake.pushEvent({
      type: 'compaction_end',
      reason: 'overflow',
      aborted: false,
    });
    fake.pushEvent({
      type: 'compaction_end',
      reason: 'threshold',
      aborted: false,
      result: { summary: 'Malformed', tokensBefore: 'many' },
    });
    await settleIo();

    const compactions = published.events
      .flatMap((event) => event.type === 'rows' ? event.rows.map((row) => row.message) : [])
      .filter((message) => message.type === 'compaction');
    expect(compactions).toEqual([
      expect.objectContaining({
        trigger: 'auto',
        summary: 'Threshold summary',
        preTokens: 96_000,
        postTokens: 18_000,
      }),
      expect.objectContaining({
        trigger: 'auto',
        summary: 'Overflow summary',
        preTokens: 101_000,
      }),
      expect.objectContaining({
        trigger: 'manual',
        summary: 'Manual summary',
        preTokens: 42_000,
      }),
    ]);

    fake.pushEvent({ type: 'agent_settled' });
    await turn;
    fake.pushEvent({
      type: 'compaction_end',
      reason: 'threshold',
      aborted: false,
      result: { summary: 'Unowned', tokensBefore: 60_000 },
    });
    await settleIo();
    expect(published.events
      .flatMap((event) => event.type === 'rows' ? event.rows : []))
      .toHaveLength(3);
    await runtime.shutdown();
  });

  it('[TLV5-L07.03-PI-UNIT-01] publishes sequential turns through the concrete operation that started each turn', async () => {
    const runtime = createRuntime();
    const first = collectOperation('run-a');
    const started = await runtime.startSession(baseStartRequest({ operation: first.operation }));
    await waitForActive(runtime);
    const fake = fakes[0];
    await fs.writeFile(started.nativePath, '');

    fake.pushEvent({
      type: 'message_end',
      message: {
        role: 'assistant',
        content: [{ type: 'text', text: 'from operation A' }],
        stopReason: 'stop',
        timestamp: 0,
      },
    });
    fake.pushEvent({ type: 'agent_settled' });
    await settleIo();

    const second = collectOperation('run-b');
    const secondTurn = runtime.runTurn(baseResumeRequest({
      agentSessionId: started.agentSessionId,
      chatId: 'chat-1',
      operation: second.operation,
    }));
    await waitForActive(runtime);
    fake.pushEvent({
      type: 'message_end',
      message: {
        role: 'assistant',
        content: [{ type: 'text', text: 'from operation B' }],
        stopReason: 'stop',
        timestamp: 0,
      },
    });
    fake.pushEvent({ type: 'agent_settled' });
    await secondTurn;

    expect(first.events.map((event) => [event.type, 'runId' in event ? event.runId : null]))
      .toEqual([['rows', null], ['run-ended', 'run-a']]);
    expect(second.events.map((event) => [event.type, 'runId' in event ? event.runId : null]))
      .toEqual([['rows', null], ['run-ended', 'run-b']]);
    expect(JSON.stringify(first.events)).toContain('from operation A');
    expect(JSON.stringify(first.events)).not.toContain('from operation B');
    expect(JSON.stringify(second.events)).toContain('from operation B');
    expect(JSON.stringify(second.events)).not.toContain('from operation A');
    await runtime.shutdown();
  });

  it('[TLV5-L07.04-PI-UNIT-01] keeps an active turn route when another chat collides on the same native session', async () => {
    const runtime = createRuntime();
    const first = collectOperation('run-a');
    const started = await runtime.startSession(baseStartRequest({
      chatId: 'chat-a',
      operation: first.operation,
    }));
    const colliding = collectOperation('run-b');
    await waitForActive(runtime);

    await expect(runtime.runTurn(baseResumeRequest({
      agentSessionId: started.agentSessionId,
      chatId: 'chat-b',
      operation: colliding.operation,
    }))).rejects.toThrow(/already running/);

    fakes[0].pushEvent({
      type: 'message_end',
      message: {
        role: 'assistant',
        content: [{ type: 'text', text: 'still belongs to A' }],
        stopReason: 'stop',
        timestamp: 0,
      },
    });
    fakes[0].pushEvent({ type: 'agent_settled' });
    await settleIo();

    expect(JSON.stringify(first.events)).toContain('still belongs to A');
    expect(first.events.at(-1)).toMatchObject({ type: 'run-ended', runId: 'run-a' });
    expect(colliding.events).toEqual([]);
    await runtime.shutdown();
  });

  it('[TLV5-L07.05-PI-UNIT-01] logs and drops a message emitted without an active turn', async () => {
    const warnings: Array<{ message: string; context: unknown }> = [];
    const runtime = createRuntime({
      logger: {
        ...testLogger,
        warn(message, context) {
          warnings.push({ message, context });
        },
      },
    });
    const operation = collectOperation('run-a');
    await runtime.startSession(baseStartRequest({ operation: operation.operation }));
    await waitForActive(runtime);
    fakes[0].pushEvent({ type: 'agent_settled' });
    await settleIo();
    fakes[0].pushEvent({
      type: 'message_end',
      message: {
        role: 'assistant',
        content: [{ type: 'text', text: 'unnamed late output' }],
        stopReason: 'stop',
        timestamp: 0,
      },
    });
    await settleIo();

    expect(operation.events).toHaveLength(1);
    expect(operation.events[0]).toMatchObject({ type: 'run-ended', runId: 'run-a' });
    expect(warnings).toContainEqual(expect.objectContaining({
      message: 'Ignoring Pi message without an active turn',
    }));
    await runtime.shutdown();
  });

  it('keeps malformed output and stderr content out of diagnostics', async () => {
    const privateContent = 'private-pi-transcript-content';
    const diagnostics: unknown[][] = [];
    const runtime = createRuntime({
      logger: {
        debug(...args) { diagnostics.push(args); },
        info(...args) { diagnostics.push(args); },
        warn(...args) { diagnostics.push(args); },
        error(...args) { diagnostics.push(args); },
      },
    });

    await runtime.startSession(baseStartRequest());
    fakes[0].pushRaw(`{${privateContent}`);
    fakes[0].pushStderr(`${privateContent}\n`);
    fakes[0].pushEvent({ type: 'agent_settled' });
    await settleIo();
    await runtime.shutdown();

    expect(JSON.stringify(diagnostics)).not.toContain(privateContent);
  });

  it('[TLV5-L07.08-PI-UNIT-01] contains a closed publisher and keeps the native session reusable', async () => {
    const warnings: Array<{ message: string; context: Record<string, unknown> }> = [];
    const runtime = createRuntime({
      logger: {
        ...testLogger,
        warn(message, context) {
          warnings.push({ message, context });
        },
      },
    });
    const started = await runtime.startSession(baseStartRequest({
      operation: {
        runId: 'run-stale',
        publish() {
          throw new Error('Transcript producer sink is closed');
        },
      },
    }));
    await waitForActive(runtime);
    const fake = fakes[0];

    fake.pushEvent({
      type: 'message_end',
      message: {
        role: 'assistant',
        content: [{ type: 'text', text: 'rejected stale output' }],
        stopReason: 'stop',
        timestamp: 0,
      },
    });
    fake.pushEvent({ type: 'agent_settled' });
    await settleIo();

    expect(warnings.map(({ message, context }) => [message, context.eventType, context.error]))
      .toEqual([
        ['Pi publisher rejected an event', 'steerable', 'Transcript producer sink is closed'],
        ['Pi publisher rejected an event', 'rows', 'Transcript producer sink is closed'],
        ['Pi publisher rejected an event', 'run-ended', 'Transcript producer sink is closed'],
      ]);

    await fs.writeFile(started.nativePath, '');
    const current = collectOperation('run-current');
    const currentTurn = runtime.runTurn(baseResumeRequest({
      agentSessionId: started.agentSessionId,
      chatId: 'chat-1',
      nativePath: started.nativePath,
      operation: current.operation,
    }));
    await waitForActive(runtime, started.agentSessionId);
    fake.pushEvent({
      type: 'message_end',
      message: {
        role: 'assistant',
        content: [{ type: 'text', text: 'accepted current output' }],
        stopReason: 'stop',
        timestamp: 0,
      },
    });
    fake.pushEvent({ type: 'agent_settled' });
    await currentTurn;

    expect(current.events.map((event) => event.type)).toEqual(['rows', 'run-ended']);
    expect(current.events[0]).toMatchObject({
      type: 'rows',
      rows: [{ message: { type: 'assistant-message', content: 'accepted current output' } }],
    });
    await runtime.shutdown();
  });

  it('settles a tool-only turn without waiting for native persistence', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const turn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);

    const fake = fakes[0];
    // The finalized assistant carries only a tool call and renders no text,
    // and the tool result finalizes as its own native message.
    fake.pushEvent({
      type: 'message_end',
      message: {
        role: 'assistant',
        content: [{ type: 'toolCall', id: 'call-1', name: 'bash', arguments: { command: 'true' } }],
        stopReason: 'toolUse',
        timestamp: 0,
      },
    });
    fake.pushEvent({
      type: 'message_end',
      message: {
        role: 'toolResult',
        content: [{ type: 'text', text: '' }],
        toolCallId: 'call-1',
        timestamp: 0,
      },
    });
    fake.pushEvent({ type: 'agent_settled' });
    await turn;

    await expect(fs.readFile(baseResumeRequest().nativePath, 'utf8')).resolves.toBe('');
    await runtime.shutdown();
  });

  it('fails the turn and retires the session when Pi rejects the prompt', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    spawnOptions.push({ promptBehavior: 'reject' });
    const runtime = createRuntime();
    const published = collectOperation('run-rejected');
    await expect(runtime.runTurn(baseResumeRequest({ operation: published.operation }))).rejects.toThrow(
      /scripted prompt rejection/,
    );
    expect(published.events).toEqual([{
      type: 'run-ended',
      runId: 'run-rejected',
      outcome: 'failed',
      error: {
        code: 'PROVIDER_FAILURE',
        message: expect.stringContaining('scripted prompt rejection'),
      },
    }]);
    await settleIo();

    // The retired process is replaced by a fresh spawn on the next turn.
    spawnOptions.push({});
    const recovery = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);
    expect(spawnMock).toHaveBeenCalledTimes(2);
    fakes[1].pushEvent({ type: 'agent_settled' });
    await recovery;
    await runtime.shutdown();
  });

  it('fails the turn when the process exits unexpectedly mid-run', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const published = collectOperation('run-exit');
    const turn = runtime.runTurn(baseResumeRequest({ operation: published.operation }));
    await waitForActive(runtime);
    fakes[0].close(7);
    await turn;
    expect(published.events).toEqual([{
      type: 'run-ended',
      runId: 'run-exit',
      outcome: 'failed',
      error: {
        code: 'PROVIDER_FAILURE',
        message: 'Pi process exited before completion (code 7)',
      },
    }]);
    await runtime.shutdown();
  });

  it('stop kills the process, emits one stop terminal, and resolves the turn', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const published = collectOperation('run-stop');
    const turn = runtime.runTurn(baseResumeRequest({ operation: published.operation }));
    await waitForActive(runtime);

    expect(runtime.isRunning('pi-session-1')).toBe(true);
    expect(runtime.abort('pi-session-1')).toBe(true);
    await turn;
    expect(published.events).toEqual([{
      type: 'run-ended',
      runId: 'run-stop',
      outcome: 'finished',
    }]);
    expect(fakes[0].proc.killed).toBe(true);
    expect(runtime.isRunning('pi-session-1')).toBe(false);

    // The next turn respawns on the same session file.
    const recovery = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);
    expect(spawnMock).toHaveBeenCalledTimes(2);
    fakes[1].pushEvent({ type: 'agent_settled' });
    await recovery;
    await runtime.shutdown();
  });

  it('stops a resumed turn while prompt preflight is still pending', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    spawnOptions.push({ promptBehavior: 'hold' });
    const runtime = createRuntime();
    const turn = runtime.runTurn(baseResumeRequest());
    while (fakes.length === 0) await new Promise((resolve) => setTimeout(resolve, 1));
    await waitForCommand(fakes[0], 'prompt');

    expect(runtime.isRunning('pi-session-1')).toBe(true);
    expect(runtime.captureSteerTarget('pi-session-1')).toBeNull();
    expect(runtime.abort('pi-session-1')).toBe(true);
    await turn;
    expect(fakes[0].proc.killed).toBe(true);
    await runtime.shutdown();
  });

  it('logs unsupported extension UI requests without wedging event routing', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const warn = mock(() => {});
    const runtime = new PiRpcRuntime({
      config: testPiConfig,
      logger: { ...testLogger, warn },
      models: testModels,
    });
    const turn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);

    fakes[0].pushEvent({ type: 'extension_ui_request', method: 'confirm' });
    fakes[0].pushEvent({ type: 'agent_settled' });
    await turn;
    expect(warn).toHaveBeenCalledWith(
      'Pi extension requested unsupported RPC UI',
      expect.objectContaining({ method: 'confirm' }),
    );
    await runtime.shutdown();
  });

  it('captures steer targets only for live active turns', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    expect(runtime.captureSteerTarget('pi-session-1')).toBeNull();

    const turn = runtime.runTurn(baseResumeRequest());
    const target = await waitForActive(runtime);
    expect(target).not.toBeNull();

    // A second capture returns a distinct opaque token.
    expect(runtime.captureSteerTarget('pi-session-1')).not.toBe(target);

    fakes[0].pushEvent({ type: 'agent_settled' });
    await turn;
    expect(runtime.captureSteerTarget('pi-session-1')).toBeNull();
    expect(runtime.abort('pi-session-1')).toBe(false);
    await runtime.shutdown();
  });

  it('reports the run steerable once Pi accepts its prompt', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const collected = collectOperation('run-steerable');
    const turn = runtime.runTurn(baseResumeRequest({ operation: collected.operation }));

    await waitForActive(runtime);
    expect(collected.steerable).toEqual([{ type: 'steerable' }]);

    fakes[0].pushEvent({ type: 'agent_settled' });
    await turn;
    expect(collected.steerable).toHaveLength(1);
    await runtime.shutdown();
  });

  it('rejects steering without a target, with a stale target, and for / input', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const turn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);

    const prepareDelivery = mock(() => Promise.resolve());
    const noTarget = await runtime.steer({
      chatId: 'chat-2',
      projectPath: baseResumeRequest().projectPath,
      agentSessionId: 'pi-session-1',
      nativeSession: null,
      target: null,
      input: 'do this instead',
      clientMessageId: 'm-1',
      prepareDelivery,
    });
    expect(noTarget).toEqual({
      kind: 'rejected',
      reason: 'no-active-turn',
      message: 'No active Pi turn',
    });

    const slash = await runtime.steer({
      chatId: 'chat-2',
      projectPath: baseResumeRequest().projectPath,
      agentSessionId: 'pi-session-1',
      nativeSession: null,
      target: runtime.captureSteerTarget('pi-session-1'),
      input: '/skill:brave-search do this',
      clientMessageId: 'm-2',
      prepareDelivery,
    });
    expect(slash.kind).toBe('rejected');
    expect(slash.reason).toBe('invalid-input');
    expect(prepareDelivery).not.toHaveBeenCalled();

    // A captured target goes stale once the turn settles.
    const staleTarget = runtime.captureSteerTarget('pi-session-1');
    fakes[0].pushEvent({ type: 'agent_settled' });
    await turn;
    const stale = await runtime.steer({
      chatId: 'chat-2',
      projectPath: baseResumeRequest().projectPath,
      agentSessionId: 'pi-session-1',
      nativeSession: null,
      target: staleTarget,
      input: 'too late',
      clientMessageId: 'm-3',
      prepareDelivery,
    });
    expect(stale.kind).toBe('rejected');
    expect(stale.reason).toBe('turn-changed');
    await runtime.shutdown();
  });

  it('accepts steering on a live turn and reuses it only after the queue drains', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const turn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);
    // User echoes do not establish steering identity.
    fakes[0].state.steering = [];
    fakes[0].pushEvent({ type: 'queue_update', steering: [], followUp: [] });
    fakes[0].pushEvent({
      type: 'message_end',
      message: { role: 'user', content: [{ type: 'text', text: 'continue' }], timestamp: 0 },
    });
    await settleIo();

    const target = runtime.captureSteerTarget('pi-session-1');
    const prepareDelivery = mock(() => Promise.resolve());
    const result = await runtime.steer({
      chatId: 'chat-2',
      projectPath: baseResumeRequest().projectPath,
      agentSessionId: 'pi-session-1',
      nativeSession: null,
      target,
      input: 'do this instead',
      clientMessageId: 'm-1',
      prepareDelivery,
    });
    expect(result).toEqual({ kind: 'accepted' });
    expect(prepareDelivery).toHaveBeenCalledTimes(1);
    expect(fakes[0].commands.some((command) =>
      command.type === 'steer' && command.message === 'do this instead')).toBe(true);

    // Provider acknowledgement then settle: the session stays warm and reusable.
    fakes[0].state.steering = [];
    fakes[0].pushEvent({ type: 'queue_update', steering: [], followUp: [] });
    fakes[0].pushEvent({
      type: 'message_end',
      message: { role: 'user', content: [{ type: 'text', text: 'do this instead' }], timestamp: 0 },
    });
    fakes[0].pushEvent({ type: 'agent_settled' });
    await turn;
    const nextTurn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);
    expect(spawnMock).toHaveBeenCalledTimes(1);
    fakes[0].pushEvent({ type: 'agent_settled' });
    await nextTurn;
    await runtime.shutdown();
  });

  it('does not attribute a matching user message to a late queued acknowledgement', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    spawnOptions.push({ steerResponseDelayMs: 30 });
    const runtime = createRuntime();
    const turn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);

    const steer = runtime.steer({
      chatId: 'chat-2',
      projectPath: baseResumeRequest().projectPath,
      agentSessionId: 'pi-session-1',
      nativeSession: null,
      target: runtime.captureSteerTarget('pi-session-1'),
      input: 'delivered before response',
      clientMessageId: 'm-early-delivery',
      prepareDelivery: () => Promise.resolve(),
    });
    await waitForCommand(fakes[0], 'steer');
    fakes[0].state.steering = [];
    fakes[0].pushEvent({ type: 'queue_update', steering: [], followUp: [] });
    fakes[0].pushEvent({
      type: 'message_end',
      message: {
        role: 'user',
        content: [{ type: 'text', text: 'delivered before response' }],
        timestamp: 0,
      },
    });
    fakes[0].pushEvent({ type: 'agent_settled' });

    await expect(steer).resolves.toMatchObject({ kind: 'failed', outcome: 'unknown' });
    await turn;
    expect(fakes[0].proc.killed).toBe(true);
    await runtime.shutdown();
  });

  it('keeps duplicate steering text in FIFO order without using text as identity', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const turn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);

    const steer = (clientMessageId) => runtime.steer({
      chatId: 'chat-2',
      projectPath: baseResumeRequest().projectPath,
      agentSessionId: 'pi-session-1',
      nativeSession: null,
      target: runtime.captureSteerTarget('pi-session-1'),
      input: 'same text',
      clientMessageId,
      prepareDelivery: () => Promise.resolve(),
    });
    await expect(steer('m-same-1')).resolves.toEqual({ kind: 'accepted' });
    await expect(steer('m-same-2')).resolves.toEqual({ kind: 'accepted' });

    fakes[0].state.steering = ['same text'];
    fakes[0].pushEvent({ type: 'queue_update', steering: ['same text'], followUp: [] });
    fakes[0].pushEvent({
      type: 'message_end',
      message: { role: 'user', content: [{ type: 'text', text: 'same text' }], timestamp: 0 },
    });
    fakes[0].state.steering = [];
    fakes[0].pushEvent({ type: 'queue_update', steering: [], followUp: [] });
    fakes[0].pushEvent({
      type: 'message_end',
      message: { role: 'user', content: [{ type: 'text', text: 'same text' }], timestamp: 0 },
    });
    fakes[0].pushEvent({ type: 'agent_settled' });

    await turn;
    expect(fakes[0].proc.killed).toBe(false);
    await runtime.shutdown();
  });

  it('fails steering as unknown and retires when the process exits after the write', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    spawnOptions.push({ steerBehavior: 'exit' });
    const runtime = createRuntime();
    const published = collectOperation('run-steer-exit');
    const turn = runtime.runTurn(baseResumeRequest({ operation: published.operation }));
    await waitForActive(runtime);

    const result = await runtime.steer({
      chatId: 'chat-2',
      projectPath: baseResumeRequest().projectPath,
      agentSessionId: 'pi-session-1',
      nativeSession: null,
      target: runtime.captureSteerTarget('pi-session-1'),
      input: 'uncertain steer',
      clientMessageId: 'm-unknown',
      prepareDelivery: () => Promise.resolve(),
    });

    expect(result).toMatchObject({ kind: 'failed', outcome: 'unknown' });
    await turn;
    expect(published.events).toEqual([{
      type: 'run-ended',
      runId: 'run-steer-exit',
      outcome: 'failed',
      error: {
        code: 'PROVIDER_FAILURE',
        message: 'Pi process exited before completion (code 7)',
      },
    }]);
    expect(runtime.captureSteerTarget('pi-session-1')).toBeNull();

    spawnOptions.push({});
    const recovery = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);
    expect(spawnMock).toHaveBeenCalledTimes(2);
    fakes[1].pushEvent({ type: 'agent_settled' });
    await recovery;
    await runtime.shutdown();
  });

  it('does not require a persisted text match when an acknowledged queue is empty at settle', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const turn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);

    const result = await runtime.steer({
      chatId: 'chat-2',
      projectPath: baseResumeRequest().projectPath,
      agentSessionId: 'pi-session-1',
      nativeSession: null,
      target: runtime.captureSteerTarget('pi-session-1'),
      input: 'late steer',
      clientMessageId: 'm-1',
      prepareDelivery: () => Promise.resolve(),
    });
    expect(result).toEqual({ kind: 'accepted' });

    // An extension can clear a queue; acceptance does not promise persistence.
    fakes[0].state.steering = [];
    fakes[0].pushEvent({ type: 'queue_update', steering: [], followUp: [] });
    fakes[0].pushEvent({ type: 'agent_settled' });
    await turn;
    await settleIo();
    expect(fakes[0].proc.killed).toBe(false);

    const nextTurn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);
    expect(spawnMock).toHaveBeenCalledTimes(1);
    fakes[0].pushEvent({ type: 'agent_settled' });
    await nextTurn;
    await runtime.shutdown();
  });

  it('retires the process when Pi settles with steering still queued', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const turn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);

    await expect(runtime.steer({
      chatId: 'chat-2',
      projectPath: baseResumeRequest().projectPath,
      agentSessionId: 'pi-session-1',
      nativeSession: null,
      target: runtime.captureSteerTarget('pi-session-1'),
      input: 'late queued steer',
      clientMessageId: 'm-queued',
      prepareDelivery: () => Promise.resolve(),
    })).resolves.toEqual({ kind: 'accepted' });

    fakes[0].pushEvent({ type: 'agent_settled' });
    await turn;
    await settleIo();
    expect(fakes[0].proc.killed).toBe(true);
    await runtime.shutdown();
  });

  it('reports an acknowledged steer that missed the run as unknown, never retryable rejection', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const turn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);

    const target = runtime.captureSteerTarget('pi-session-1');
    // Settle lands while the steer is in flight: the settle event is processed before the
    // steer response resolves, so the post-response state check catches it.
    const steerPromise = runtime.steer({
      chatId: 'chat-2',
      projectPath: baseResumeRequest().projectPath,
      agentSessionId: 'pi-session-1',
      nativeSession: null,
      target,
      input: 'racing steer',
      clientMessageId: 'm-1',
      prepareDelivery: () => Promise.resolve(),
    });
    fakes[0].pushEvent({ type: 'agent_settled' });
    const result = await steerPromise;
    expect(result.kind).toBe('failed');
    expect(result.outcome).toBe('unknown');
    await turn;
    await settleIo();
    expect(fakes[0].proc.killed).toBe(true);
    await runtime.shutdown();
  });

  for (const independentSettled of [false, true]) {
    it(`fences an independent run during reserved settlement, settled=${independentSettled}`, async () => {
      await fs.writeFile(baseResumeRequest().nativePath, '');
      spawnOptions.push({ steerBehavior: 'hold', steerDisposition: 'handled' });
      const runtime = createRuntime();
      try {
        const published = collectOperation('reserved-settle');
        const turn = runtime.runTurn(baseResumeRequest({ operation: published.operation }));
        await waitForActive(runtime);
        const steering = runtime.steer({
          chatId: 'chat-2', projectPath: baseResumeRequest().projectPath,
          agentSessionId: 'pi-session-1', nativeSession: null,
          target: runtime.captureSteerTarget('pi-session-1'), input: 'handled input',
          clientMessageId: 'handled', prepareDelivery: () => Promise.resolve(),
        });
        const command = await waitForCommand(fakes[0], 'steer');
        fakes[0].pushEvent({ type: 'message_end', message: {
          role: 'assistant', content: [{ type: 'text', text: 'original reply' }], stopReason: 'stop', timestamp: 0,
        } });
        fakes[0].pushEvent({ type: 'agent_settled' });
        fakes[0].pushEvent({ type: 'agent_start' });
        fakes[0].pushEvent({ type: 'message_end', message: {
          role: 'assistant', content: [{ type: 'text', text: 'orphan reply' }], stopReason: 'stop', timestamp: 0,
        } });
        fakes[0].pushEvent({ type: 'compaction_end', reason: 'threshold', aborted: false,
          result: { summary: 'orphan compaction', firstKeptEntryId: 'entry-1', tokensBefore: 50 } });
        if (independentSettled) fakes[0].pushEvent({ type: 'agent_settled' });
        await settleIo();
        expect(published.events.filter((event) => event.type === 'run-ended')).toEqual([]);
        fakes[0].pushEvent({ type: 'response', command: 'steer', id: command.id, success: true,
          data: { disposition: 'handled' } });
        expect(await steering).toEqual({ kind: 'accepted' });
        await turn;
        expect(published.events.filter((event) => event.type === 'run-ended')).toEqual([{
          type: 'run-ended', runId: 'reserved-settle', outcome: 'finished',
          finalResponse: { type: 'text', text: 'original reply' },
        }]);
        expect(JSON.stringify(published.events)).not.toContain('orphan');
        expect(fakes[0].proc.killed).toBe(true);

        const next = runtime.runTurn(baseResumeRequest());
        await waitForActive(runtime);
        expect(spawnMock).toHaveBeenCalledTimes(2);
        fakes.at(-1).pushEvent({ type: 'agent_settled' });
        await next;
      } finally {
        await runtime.shutdown();
      }
    });
  }

  for (const settleBeforeResponse of [false, true]) {
    for (const queue of ['empty', 'steering', 'followUp']) {
      it(`settles handled steering with late=${settleBeforeResponse}, independent=${queue}`, async () => {
        await fs.writeFile(baseResumeRequest().nativePath, '');
        spawnOptions.push({ steerBehavior: 'hold', steerDisposition: 'handled' });
        const runtime = createRuntime();
        const published = collectOperation('handled-steer');
        const turn = runtime.runTurn(baseResumeRequest({ operation: published.operation }));
        await waitForActive(runtime);
        const steering = runtime.steer({
          chatId: 'chat-2', projectPath: baseResumeRequest().projectPath,
          agentSessionId: 'pi-session-1', nativeSession: null,
          target: runtime.captureSteerTarget('pi-session-1'), input: 'handled input',
          clientMessageId: 'handled', prepareDelivery: () => Promise.resolve(),
        });
        const command = await waitForCommand(fakes[0], 'steer');
        fakes[0].pushEvent({ type: 'queue_update',
          steering: queue === 'steering' ? ['independent input'] : [],
          followUp: queue === 'followUp' ? ['independent input'] : [] });
        if (settleBeforeResponse) fakes[0].pushEvent({ type: 'agent_settled' });
        fakes[0].pushEvent({ type: 'response', command: 'steer', id: command.id, success: true,
          data: { disposition: 'handled' } });
        expect(await steering).toEqual({ kind: 'accepted' });
        if (!settleBeforeResponse) {
          expect(runtime.isRunning('pi-session-1')).toBe(true);
          expect(published.events).toEqual([]);
          fakes[0].pushEvent({ type: 'agent_settled' });
        }
        await turn;
        await settleIo();
        expect(fakes[0].proc.killed).toBe(queue !== 'empty');
        expect(published.events).toEqual([{ type: 'run-ended', runId: 'handled-steer', outcome: 'finished' }]);
        await runtime.shutdown();
      });
    }

    it(`does not infer delivery of transformed queued steering, late=${settleBeforeResponse}`, async () => {
      await fs.writeFile(baseResumeRequest().nativePath, '');
      spawnOptions.push({ steerBehavior: 'hold', steerText: 'transformed' });
      const runtime = createRuntime();
      const turn = runtime.runTurn(baseResumeRequest());
      await waitForActive(runtime);
      const steering = runtime.steer({
        chatId: 'chat-2', projectPath: baseResumeRequest().projectPath,
        agentSessionId: 'pi-session-1', nativeSession: null,
        target: runtime.captureSteerTarget('pi-session-1'), input: 'original',
        clientMessageId: 'transformed', prepareDelivery: () => Promise.resolve(),
      });
      const command = await waitForCommand(fakes[0], 'steer');
      fakes[0].pushEvent({ type: 'queue_update', steering: [], followUp: [] });
      fakes[0].pushEvent({ type: 'message_end', message: { role: 'user', content: 'transformed' } });
      if (settleBeforeResponse) fakes[0].pushEvent({ type: 'agent_settled' });
      fakes[0].pushEvent({ type: 'response', command: 'steer', id: command.id, success: true,
        data: { disposition: 'queued' } });
      expect(await steering).toMatchObject(settleBeforeResponse
        ? { kind: 'failed', outcome: 'unknown' }
        : { kind: 'accepted' });
      if (!settleBeforeResponse) fakes[0].pushEvent({ type: 'agent_settled' });
      await turn;
      await settleIo();
      expect(fakes[0].proc.killed).toBe(settleBeforeResponse);
      await runtime.shutdown();
    });
  }

  it.each(['started', 'invalid', undefined])('retires on a malformed steer disposition: %s', async (disposition) => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    spawnOptions.push({ steerBehavior: 'hold' });
    const runtime = createRuntime();
    const turn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);
    const steering = runtime.steer({
      chatId: 'chat-2', projectPath: baseResumeRequest().projectPath,
      agentSessionId: 'pi-session-1', nativeSession: null,
      target: runtime.captureSteerTarget('pi-session-1'), input: 'input',
      clientMessageId: 'malformed', prepareDelivery: () => Promise.resolve(),
    });
    const command = await waitForCommand(fakes[0], 'steer');
    fakes[0].pushEvent({ type: 'response', command: 'steer', id: command.id,
      success: true, data: { disposition } });
    expect(await steering).toMatchObject({ kind: 'failed', outcome: 'unknown' });
    await turn;
    expect(fakes[0].proc.killed).toBe(true);
    await runtime.shutdown();
  });

  it('defers settlement while a steer delivery is reserved', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const published = collectOperation('run-held-steer');
    const turn = runtime.runTurn(baseResumeRequest({ operation: published.operation }));
    await waitForActive(runtime);

    let releasePrepare;
    const prepareDelivery = () => new Promise((resolve) => {
      releasePrepare = resolve;
    });
    const steerPromise = runtime.steer({
      chatId: 'chat-2',
      projectPath: baseResumeRequest().projectPath,
      agentSessionId: 'pi-session-1',
      nativeSession: null,
      target: runtime.captureSteerTarget('pi-session-1'),
      input: 'held steer',
      clientMessageId: 'm-1',
      prepareDelivery,
    });
    await settleIo();

    // Settle arrives mid-delivery: finish is stashed until the reservation releases.
    fakes[0].pushEvent({ type: 'agent_settled' });
    await settleIo();
    expect(published.events).toEqual([]);
    expect(runtime.captureSteerTarget('pi-session-1')).toBeNull();

    releasePrepare();
    await expect(steerPromise).resolves.toMatchObject({
      kind: 'rejected',
      reason: 'turn-changed',
    });
    await turn;
    expect(published.events).toEqual([{
      type: 'run-ended',
      runId: 'run-held-steer',
      outcome: 'finished',
    }]);
    expect(fakes[0].proc.killed).toBe(false);
    await runtime.shutdown();
  });

  it('classifies provider steer rejections instead of reporting unknown', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    spawnOptions.push({ steerBehavior: 'reject' });
    const runtime = createRuntime();
    const turn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);

    const result = await runtime.steer({
      chatId: 'chat-2',
      projectPath: baseResumeRequest().projectPath,
      agentSessionId: 'pi-session-1',
      nativeSession: null,
      target: runtime.captureSteerTarget('pi-session-1'),
      input: 'rejected steer',
      clientMessageId: 'm-1',
      prepareDelivery: () => Promise.resolve(),
    });
    expect(result.kind).toBe('rejected');
    expect(result.reason).toBe('invalid-input');
    fakes[0].pushEvent({ type: 'agent_settled' });
    await turn;
    await runtime.shutdown();
  });

  it('drains fragmented stderr lines through the logger', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const info = mock(() => {});
    const runtime = new PiRpcRuntime({
      config: testPiConfig,
      logger: { ...testLogger, info },
      models: testModels,
    });
    const turn = runtime.runTurn(baseResumeRequest());
    await waitForActive(runtime);

    fakes[0].pushStderr('first line\npartial');
    fakes[0].pushStderr(' line\n');
    fakes[0].pushEvent({ type: 'agent_settled' });
    await turn;
    await settleIo();

    expect(info.mock.calls.map((call) => call[1])).toEqual([
      { sessionId: 'pi-session-1', lineLength: 10 },
      { sessionId: 'pi-session-1', lineLength: 12 },
    ]);
    await runtime.shutdown();
  });

  it('shuts down by settling active turns and killing every process', async () => {
    await fs.writeFile(baseResumeRequest().nativePath, '');
    const runtime = createRuntime();
    const published = collectOperation('run-shutdown');
    const turn = runtime.runTurn(baseResumeRequest({ operation: published.operation }));
    await waitForActive(runtime);
    await runtime.shutdown();
    await turn;
    expect(fakes[0].proc.killed).toBe(true);
    expect(published.events).toEqual([]);
    expect(runtime.getRunningSessions()).toEqual([]);
    expect(runtime.captureSteerTarget('pi-session-1')).toBeNull();
  });
});
