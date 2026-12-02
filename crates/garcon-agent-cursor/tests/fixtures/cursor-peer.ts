#!/usr/bin/env bun
import { appendFileSync, existsSync } from 'node:fs';
import { createInterface } from 'node:readline';

const root = import.meta.dir;
if (process.argv[2] === 'status') {
  console.log(existsSync(`${root}/bad-status`) ? 'SYNTHETIC_SENTINEL' : '{"status":"authenticated","email":"dev@example.test"}');
  process.exit(0);
}
if (process.argv[2] === 'models') {
  if (existsSync(`${root}/bad-models`)) {
    console.error('Synthetic listing failure.');
    process.exit(4);
  }
  console.log('Models\n- gpt-5.5-extra-high - GPT-5.5 Extra High\n* auto (Auto)');
  process.exit(0);
}

const sessionId = 'cursor-session';
const variants: Record<string, string[]> = {
  mode: ['agent', 'plan', 'ask'], model: ['default', 'composer-2.5', 'gpt-5.5', 'claude-opus-4-8'],
  context: ['272k', '1m'], reasoning: ['none', 'low', 'medium', 'high', 'extra-high'],
  effort: ['low', 'medium', 'high', 'xhigh', 'max'], thinking: ['false', 'true'], fast: ['false', 'true'],
};
const current: Record<string, string> = { mode: 'agent', model: 'default', context: '272k', reasoning: 'medium', effort: 'medium', thinking: 'false', fast: 'false' };
const configOptions = () => Object.entries(variants).map(([id, values]) => ({ id, currentValue: current[id], options: values.map(value => ({ value })) }));
const send = (...frames: object[]) => process.stdout.write(frames.map(frame => JSON.stringify({ jsonrpc: '2.0', ...frame }) + '\n').join(''));
const result = (id: string | number, result: unknown) => ({ id, result });
const end = (id: string | number) => result(id, { stopReason: 'end_turn' });
const update = (sessionUpdate: string, content: unknown) => ({ method: 'session/update', params: { sessionId, update: { sessionUpdate, content } } });

let pending: number | undefined;
const mode = process.env.GARCON_TEST_CURSOR_SETTING;
for await (const line of createInterface({ input: process.stdin })) {
  const frame = JSON.parse(line);
  const { id, method, params, result: response } = frame;
  appendFileSync(`${root}/received.jsonl`, line + '\n');
  switch (method) {
    case 'initialize':
      send(result(id, { protocolVersion: 1, agentCapabilities: { loadSession: true }, authMethods: [{ id: 'cursor_login' }] }));
      break;
    case 'authenticate': send(result(id, {})); break;
    case 'session/new': send(result(id, { sessionId, configOptions: configOptions() })); break;
    case 'session/load':
      if (mode === 'hold-load') {
        while (!existsSync(`${root}/release-load`)) await Bun.sleep(5);
      }
      send(result(id, { configOptions: configOptions() }));
      break;
    case 'session/set_config_option':
      if (mode === 'hold-config') break;
      if (mode !== 'wrong-reasoning' || params.configId !== 'reasoning') current[params.configId] = params.value;
      if (mode === 'omit-reasoning') variants.reasoning = ['none', 'low', 'medium', 'high'];
      send(result(id, { configOptions: configOptions() }));
      break;
    case 'session/prompt': {
      const text = params.prompt[0]?.text;
      if (text === 'hold') {
        pending = id;
        send(update('agent_message_chunk', { text: 'Held.' }));
      } else if (text === 'question') {
        pending = id;
        send({ id: 'permission-1', method: 'cursor/ask_question', params: {
          sessionId, toolCallId: 'call-1', title: 'Question', questions: [{ id: 'question-1', prompt: 'Pick one', options: [{ id: 'answer-1', label: 'One' }], allowMultiple: false }],
        } });
      } else if (text === 'plan') {
        pending = id;
        send({ id: 'permission-1', method: 'cursor/create_plan', params: { sessionId, toolCallId: 'plan-1', plan: 'Synthetic plan.' } });
      } else if (text === 'resume-permissions') {
        pending = id;
        const once = { optionId: 'once', kind: 'allow_once' };
        const always = { optionId: 'always', kind: 'allow_always' };
        const ask = (id: string, kind: string, options: typeof once[]) => ({
          id, method: 'session/request_permission', params: {
            sessionId, toolCall: { toolCallId: id, kind, toolName: kind === 'edit' ? 'Edit' : 'Bash' }, options,
          },
        });
        send(ask('edit-once', 'edit', [always, once]), ask('command', 'execute', [once]),
          ask('persistent-edit', 'edit', [always]), ask('persistent-command', 'execute', [always]));
      } else if (text === 'permission' || text === 'edit-permission') {
        pending = id;
        const toolCall = text === 'edit-permission'
          ? { toolCallId: 'edit-1', kind: 'edit', rawInput: { path: 'file.txt', oldText: 'old', newText: 'new' } }
          : { toolCallId: 'bash-1', kind: 'execute', rawInput: { command: 'echo synthetic' } };
        send({ id: 'permission-1', method: 'session/request_permission', params: {
          sessionId, toolCall,
          options: [{ optionId: 'yes', kind: 'allow_once' }, { optionId: 'no', kind: 'reject_once' }],
        } });
      } else {
        send({ method: 'session/update', params: { update: { sessionUpdate: 'agent_message_chunk', content: 'Unaddressed.' } } });
        send(update('agent_thought_chunk', { text: '  Thinking...  ' }), update('agent_message_chunk', { content: ` Reply: ${text} ` }), end(id));
      }
      break;
    }
    default: {
      if (pending !== undefined && id === 'command' && mode === 'hold-load') {
        send(end(pending));
        pending = undefined;
        break;
      }
      if (pending === undefined || id !== 'permission-1') break;
      const outcome = response.outcome?.optionId ?? response.outcome?.outcome;
      send(update('agent_message_chunk', { text: `Answered: ${outcome}` }), end(pending));
      pending = undefined;
    }
  }
}
