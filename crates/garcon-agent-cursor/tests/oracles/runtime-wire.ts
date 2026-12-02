import { AcpAgentRuntime } from '../../../../legacy/server-agents/common/src/acp/agent-runtime.ts';
import { runtimeOperation, type AgentRuntimeEvent } from '../../../../legacy/server-agents/common/src/execution/runtime-events.ts';
import { CursorAcpEventConverter } from '../../../../legacy/server-agents/cursor/src/agents/cursor/cursor-acp-event-converter.ts';
import { createCursorAcpPolicy } from '../../../../legacy/server-agents/cursor/src/agents/cursor/cursor-acp-policy.ts';

const [binary, projectPath] = process.argv.slice(2);
if (!binary || !projectPath) throw new Error('Expected a synthetic CLI path and project');
const policy = createCursorAcpPolicy({ binary: () => binary, apiKey: () => null });
const runtime = new AcpAgentRuntime(policy, { converter: new CursorAcpEventConverter() });
const output: unknown[] = [];
const first = Promise.withResolvers<void>();
const publish = (event: AgentRuntimeEvent) => {
  if (event.type === 'rows') {
    for (const row of event.rows) {
      const { timestamp: _, ...message } = row.message;
      output.push(message);
    }
  }
  if (event.type === 'run-ended') {
    output.push({ runId: event.runId, outcome: event.outcome, finalResponse: event.finalResponse, error: event.error });
    if (event.runId === 'first') first.resolve();
  }
};
const request = { chatId: 'chat-1', projectPath, model: 'gpt-5.5-xhigh-fast', permissionMode: 'default' as const, thinkingMode: 'none' as const };
try {
  const session = await runtime.startSession({ ...request, command: 'First.', operation: runtimeOperation('first', publish) });
  await first.promise;
  runtime.releaseSession(request.chatId, session.agentSessionId);
  await runtime.runTurn({ ...request, model: 'default', agentSessionId: session.agentSessionId, command: 'Second.', operation: runtimeOperation('second', publish) });
  console.log(JSON.stringify({ session, output }));
} finally { runtime.shutdown(); }
