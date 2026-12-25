import { expect, test } from 'bun:test';
import {
  isWorkflowModelSpec, isWorkflowProjectSpec, isWorkflowTurnReceipt, isWorkflowTurnResult,
} from '../workflow-types.js';

const role = {
  kind: 'model', executorId: 'remote', agentId: 'a', model: 'm',
  apiProviderId: null, modelEndpointId: null, thinkingMode: null,
};

test('accepts executor-qualified models and projects without granting permissions', () => {
  expect(isWorkflowModelSpec(role)).toBe(true);
  expect(isWorkflowModelSpec({
    ...role, apiProviderId: 'p', modelEndpointId: 'e', thinkingMode: 'high',
  })).toBe(true);
  const project = { kind: 'project', executorId: 'remote', projectPath: '/repo' };
  expect(isWorkflowProjectSpec(project)).toBe(true);
  expect(isWorkflowProjectSpec({ ...project, allowNew: true })).toBe(false);
  expect(isWorkflowProjectSpec({ ...project, projectPath: ' ' })).toBe(false);
  expect(isWorkflowProjectSpec({ ...project, executorId: null })).toBe(false);
});

test.each([
  null, ['a', 'm'], { model: 'm' }, { agentId: 'a' },
  { ...role, agentId: ' ' }, { ...role, model: 1 }, { ...role, model: '' },
  { ...role, apiProviderId: ' ' }, { ...role, modelEndpointId: 'e' },
  { ...role, thinkingMode: undefined }, { ...role, thinkingMode: 'think-hard' },
  { ...role, executorId: '' }, { ...role, permissionMode: 'plan' },
])('rejects malformed workflow model %j', value => expect(isWorkflowModelSpec(value)).toBe(false));

test.each(['chat', 'shell'])('validates exact %s receipts and results', kind => {
  const identity = { kind, chatId: 'c', turnId: 't', delivery: 'started' };
  const receipt = { ...identity, receiptId: 'r' };
  expect(isWorkflowTurnReceipt(receipt)).toBe(true);
  expect(isWorkflowTurnReceipt({ ...receipt, delivery: 'steered' })).toBe(kind === 'chat');
  expect(isWorkflowTurnReceipt({ ...receipt, extra: null })).toBe(false);
  expect(isWorkflowTurnReceipt(identity)).toBe(false);
  const empty = kind === 'chat' ? { text: null, checkpoint: null } : { exitCode: null, output: null, complete: null };
  const running = { ...identity, status: 'running', error: null, ...empty };
  expect(isWorkflowTurnResult(running)).toBe(true);
  expect(isWorkflowTurnResult({ ...running, status: 'unknown', error: 'lost' })).toBe(true);
  expect(isWorkflowTurnResult({ ...running, status: 'failed' })).toBe(false);
  const completed = {
    ...running, status: 'completed',
    ...(kind === 'chat' ? { text: '' } : { exitCode: 0, output: '', complete: true }),
  };
  expect(isWorkflowTurnResult(completed)).toBe(true);
  for (const key of Object.keys(completed)) {
    const missing = Object.fromEntries(Object.entries(completed).filter(([name]) => name !== key));
    expect(isWorkflowTurnResult(missing)).toBe(false);
  }
  expect(isWorkflowTurnResult({ ...completed, status: 'running' })).toBe(false);
  expect(isWorkflowTurnResult({ ...completed, complete: false })).toBe(kind === 'shell');
  if (kind === 'shell') {
    expect(isWorkflowTurnResult({ ...completed, complete: null })).toBe(false);
    expect(isWorkflowTurnResult({ ...completed, output: null })).toBe(false);
    expect(isWorkflowTurnResult({ ...completed, exitCode: 1 })).toBe(false);
  }
  expect(isWorkflowTurnResult({ ...completed, kind: kind === 'chat' ? 'shell' : 'chat' })).toBe(false);
});
