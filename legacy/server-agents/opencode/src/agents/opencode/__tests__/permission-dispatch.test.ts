import { describe, it, expect, mock } from 'bun:test';
import { runtimeOperation, type AgentRuntimeEvent } from '@garcon/server-agent-common/execution/runtime-events';
import { OpenCodeOperationRoutes } from '../operation-routes.js';
import { OpenCodeDecisionController } from '../permissions.js';
import { createOpenCodeTurnContext } from '../turn-events.js';

const logger = { debug() {}, info() {}, warn() {}, error() {} };
const deny = { allow: false };
type ReplyResult = { data: boolean } | { error: { message: string }; response: { status: number } };
type PermissionClient = { permission: { reply: () => Promise<ReplyResult> } };

function fixture(getClient: () => Promise<PermissionClient>) {
  const events: AgentRuntimeEvent[] = [];
  const operation = runtimeOperation('run', event => { events.push(event); });
  const controller = new OpenCodeDecisionController({
    logger,
    publish: (_session, owner, event) => owner.publish(event),
    getClient,
    runScopedRequest: (_label, scope, send) => send(new AbortController().signal, scope),
    getSession: () => undefined,
    failTurn: () => { throw new Error('Unexpected turn failure'); },
  });
  const turn = createOpenCodeTurnContext(operation);
  turn.assistantMessageIds.add('assistant');
  const route = new OpenCodeOperationRoutes(logger).register('session', 'chat', turn, false, 'default', undefined);
  expect(controller.handle(null, {
    type: 'permission.asked',
    properties: { sessionID: 'session', id: 'request', permission: 'bash', tool: { messageID: 'assistant' } },
  }, { kind: 'operation', sessionId: 'session' }, route)).toBe(true);
  const [event] = events.splice(0);
  if (event?.type !== 'permission' || event.lifecycle.kind !== 'requested' || !event.decision) {
    throw new Error('Expected a permission request with a response capability');
  }
  return { controller, events, respond: event.decision.respond };
}

describe('OpenCode permission answer dispatch', () => {
  it('permits retry when the permission client fails before dispatch', async () => {
    const reply = mock(async () => ({ data: true }));
    const getClient = mock(async () => ({ permission: { reply } }));
    getClient.mockImplementationOnce(async () => { throw new Error('no provider client'); });
    const { controller, respond, events } = fixture(getClient);
    await expect(respond(deny)).rejects.toThrow('no provider client');
    expect(reply).not.toHaveBeenCalled();
    expect(events).toEqual([]);
    expect(controller.idle).toBe(false);
    await respond(deny);
    expect(reply).toHaveBeenCalledTimes(1);
    expect(controller.idle).toBe(true);
  });

  it('does not cancel an ambiguous answer after dispatch when the session settles', async () => {
    const reply = mock(async () => ({ error: { message: 'reply failed' }, response: { status: 500 } }));
    const { controller, respond, events } = fixture(async () => ({ permission: { reply } }));
    await expect(respond(deny)).rejects.toThrow('reply failed');
    expect(reply).toHaveBeenCalledTimes(1);
    controller.cancelForSession('session', 'session-complete');
    expect(events).toEqual([]);
    expect(controller.idle).toBe(true);
  });
});
