import { OpenCodeRuntime } from '../../../../legacy/server-agents/opencode/src/agents/opencode/opencode.ts';
import type { OpenCodeStartRequest } from '../../../../legacy/server-agents/opencode/src/agents/opencode/runtime-types.ts';
import { coordinatorTrace } from '../../../garcon-execution/tests/support/coordinator-oracle.ts';

const receipts = [];
for (const cause of ['admission-stop', 'admission-shutdown', 'admission-deletion'] as const) {
  const byOperation = [];
  for (const operation of ['start', 'resume', 'compact'] as const) {
    const runtime = new OpenCodeRuntime({
      createInstance: async () => { throw new Error('Cancelled admission must not start OpenCode'); },
    });
    try {
      const result = await coordinatorTrace(cause, async (executionAdmission) => {
        const request: OpenCodeStartRequest = {
          chatId: 'chat-1',
          projectPath: '/fixture',
          model: 'fixture',
          permissionMode: 'default',
          thinkingMode: 'none',
          operation: { runId: 'fixture', publish() {} },
          executionAdmission,
          command: 'synthetic',
        };
        switch (operation) {
          case 'start': await runtime.startSession(request); break;
          case 'resume': await runtime.runTurn({ ...request, agentSessionId: 'session' }); break;
          case 'compact': await runtime.compact({ ...request, agentSessionId: 'session' }); break;
        }
      });
      byOperation.push(result.values[0]);
    } finally {
      await runtime.shutdown();
    }
  }
  receipts.push(byOperation);
}
console.log(JSON.stringify(receipts));
