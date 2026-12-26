#!/usr/bin/env bun
import { createConnection } from 'node:net';
import { createInterface } from 'node:readline';
import { resolve } from 'node:path';

if (process.env.PI_PROXY_CHECK === 'yes') {
  process.env.PI_PROXY_PRESENT = String(
    Object.keys(process.env).some((key) => /^(http|https|no|all)_proxy$/i.test(key)),
  );
}
const options = JSON.parse(process.env.GARCON_TEST_PI_OPTIONS ?? '{}');
const sessionId = options.sessionId ?? 'pi-session-1';
const state = {
  sessionId,
  sessionFile: options.sessionFile ?? resolve(process.cwd(), '..', 'sessions', `${sessionId}.jsonl`),
  modelProvider: options.modelProvider ?? 'github-copilot',
  modelId: options.modelId ?? 'gpt-5.4',
  modelReasoning: options.modelReasoning ?? true,
  thinkingLevelMap: options.thinkingLevelMap ?? { xhigh: 'xhigh' },
  thinkingLevel: options.thinkingLevel ?? 'off',
  steering: [] as string[],
};
const behavior = {
  setSteeringMode: options.setSteeringMode ?? 'accept',
  getState: options.getState ?? 'accept',
  prompt: options.prompt ?? 'accept',
  promptDisposition: options.promptDisposition ?? 'started',
  steer: options.steer ?? 'accept',
  steerDisposition: options.steerDisposition ?? 'queued',
  steerText: options.steerText,
  steerResponseDelayMs: options.steerResponseDelayMs ?? 0,
};
const behaviorOf: Record<string, keyof typeof behavior> = {
  set_steering_mode: 'setSteeringMode',
  get_state: 'getState',
  prompt: 'prompt',
  steer: 'steer',
};
const held = new Map<string, any>();

let control: import('node:net').Socket | null = null;
let closed = false;
const queued: string[] = [];
const report = (message: object) => {
  if (!options.control) return;
  const line = JSON.stringify(message) + '\n';
  if (control) control.write(line);
  else queued.push(line);
};
const send = (frame: unknown) => {
  if (!closed) process.stdout.write(JSON.stringify(frame) + '\n');
};
send({ type: 'extension_ui_request', method: 'setStatus', statusKey: process.env.GARCON_PI_PERMISSION_MARK, statusText: 'ready' });
const respond = (id: string, body: object, delayMs = 0) => {
  setTimeout(() => {
    if (!closed) send({ id, ...body });
  }, delayMs);
};
const exit = (code: number) => {
  if (closed) return;
  closed = true;
  setTimeout(() => process.exit(code), 5);
};

if (options.control) {
  const socket = createConnection(options.control);
  socket.on('error', () => {
    control = null;
  });
  socket.on('connect', () => {
    control = socket;
    for (const line of queued.splice(0)) control.write(line);
    void applyControls(socket);
  });
}

async function applyControls(socket: import('node:net').Socket) {
  for await (const line of createInterface({ input: socket })) {
    if (!line.trim()) continue;
    const message = JSON.parse(line);
    if ('event' in message) send(message.event);
    if ('raw' in message) process.stdout.write(`${message.raw}\n`);
    if ('stderr' in message) process.stderr.write(message.stderr);
    if ('steering' in message) state.steering = message.steering;
    if ('behavior' in message) {
      Object.assign(behavior, message.behavior);
      for (const [id, command] of [...held]) {
        if (behavior[behaviorOf[command.type]] === 'hold') continue;
        held.delete(id);
        handleCommand(command, true);
      }
    }
    if ('id' in message) report({ pushed: message.id });
    if ('close' in message) exit(message.close);
  }
}

function handleCommand(command: any, replay = false) {
  if (!replay) report({ command });
  const id: string = command.id;
  if (typeof id !== 'string') return;
  const hold = () => {
    held.set(id, command);
  };
  switch (command.type) {
    case 'set_steering_mode':
      if (behavior.setSteeringMode === 'hold') return hold();
      respond(id, { type: 'response', command: 'set_steering_mode', success: true });
      return;
    case 'get_state':
      if (behavior.getState === 'hold') return hold();
      respond(id, {
        type: 'response',
        command: 'get_state',
        success: true,
        data: {
          sessionId: state.sessionId,
          sessionFile: state.sessionFile,
          steeringMode: 'all',
          thinkingLevel: state.thinkingLevel,
          model: options.omitModel ? undefined : {
            provider: state.modelProvider,
            id: state.modelId,
            reasoning: state.modelReasoning,
            thinkingLevelMap: state.thinkingLevelMap,
          },
        },
      });
      return;
    case 'prompt':
      if (behavior.prompt === 'hold') return hold();
      if (behavior.prompt === 'reject') {
        respond(id, { type: 'response', command: 'prompt', success: false, error: 'scripted prompt rejection' });
        return;
      }
      respond(id, {
        type: 'response',
        command: 'prompt',
        success: true,
        data: { disposition: behavior.promptDisposition },
      });
      return;
    case 'steer':
      if (behavior.steer === 'reject') {
        respond(id, {
          type: 'response',
          command: 'steer',
          success: false,
          error: 'Extension command "/x" cannot be queued as steering',
        });
        return;
      }
      if (!replay) {
        if (behavior.steerDisposition !== 'handled') state.steering.push(behavior.steerText ?? command.message);
        send({ type: 'queue_update', steering: [...state.steering], followUp: [] });
      }
      if (behavior.steer === 'exit') return void setTimeout(() => exit(7), 0);
      if (behavior.steer === 'hold') return hold();
      respond(
        id,
        { type: 'response', command: 'steer', success: true, data: { disposition: behavior.steerDisposition } },
        behavior.steerResponseDelayMs,
      );
      return;
    case 'abort':
      respond(id, { type: 'response', command: 'abort', success: true });
      return;
    default:
      respond(id, { type: 'response', command: command.type, success: true });
  }
}

const onSignal = (signal: string) => {
  report({ signal });
  if (options.killDelayMs) setTimeout(() => exit(143), options.killDelayMs);
  else if (!options.holdExit) exit(143);
};
for (const signal of ['SIGTERM', 'SIGINT', 'SIGHUP', 'SIGQUIT'] as const) process.on(signal, onSignal);

report({
  spawned: {
    pid: process.pid,
    args: Bun.argv.slice(2),
    env: Object.fromEntries(Object.entries(process.env).filter(([key]) => key.startsWith('PI_'))),
  },
});
setInterval(() => {}, 1_000);

if (options.exitAfterMs !== undefined) {
  setTimeout(() => exit(1), options.exitAfterMs);
} else {
  for await (const line of createInterface({ input: process.stdin })) {
    if (!line.trim()) continue;
    handleCommand(JSON.parse(line));
  }
}
