import { appendFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { mock } from 'bun:test';

const source = createRequire(new URL('../../../../legacy/server-agents/antigravity/src/agents/antigravity/__tests__/plan-schedule-result.test.ts', import.meta.url))
  .resolve('@garcon/server-agent-common/search/message-projector');
const projector = await import(source) as typeof import('../../../../legacy/server-agents/common/src/search/message-projector.ts');
const { projectSearchMessage } = projector;
const destination = process.env.GARCON_PROJECTION_INPUTS;
if (!destination) throw new Error('Set GARCON_PROJECTION_INPUTS to a scratch JSONL path.');
mock.module(source, () => ({
  ...projector,
  projectSearchMessage(message: Parameters<typeof projectSearchMessage>[0]) {
    appendFileSync(destination, `${JSON.stringify({ fn: 'projectSearchMessage', args: [message] })}\n`);
    return projectSearchMessage(message);
  },
}));
