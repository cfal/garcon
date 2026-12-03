import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { ScheduledPromptRunLog } from '../../../../legacy/server/controller/scheduled-prompts/run-log.ts';
import { ScheduledPromptScheduler, type CronRuntime } from '../../../../legacy/server/controller/scheduled-prompts/scheduler.ts';
import { ScheduledPromptStore } from '../../../../legacy/server/controller/scheduled-prompts/store.ts';
import type { ScheduledPrompt, ScheduledPromptsInvalidationReason } from '../../../../../common/scheduled-prompts.ts';

type Step =
  | { operation: 'fire'; at: string; index: number }
  | { operation: 'setEnabled'; at: string; expectedRevision: number; id: string; enabled: boolean }
  | { operation: 'snapshot'; at: string }
  | { operation: 'stop'; at: string };

export async function runSchedulerScript(input: {
  prompts: ScheduledPrompt[];
  now: string;
  steps: Step[];
  failDispatch: boolean;
}) {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'garcon-cron-record-'));
  const originalDate = globalThis.Date;
  let clock = originalDate.parse(input.now);
  try {
    globalThis.Date = class extends originalDate {
      constructor(value?: string | number) { super(value ?? clock); }
      static now() { return clock; }
    } as DateConstructor;
    await fs.writeFile(path.join(directory, 'scheduled-prompts.json'), JSON.stringify({
      version: 4, revision: 0, prompts: input.prompts,
    }));
    const jobs: { expression: string; stopped: boolean; stop(): void; fire(): Promise<unknown> }[] = [];
    const cron: CronRuntime = { schedule(expression, handler) {
      const job = {
        expression, stopped: false,
        stop() { this.stopped = true; },
        async fire() { return handler.call(this as Bun.CronJob); },
      };
      jobs.push(job);
      return job as Bun.CronJob;
    } };
    const calls: string[][] = [];
    const reasons: ScheduledPromptsInvalidationReason[] = [];
    const store = new ScheduledPromptStore(directory);
    const runLog = new ScheduledPromptRunLog();
    const scheduler = new ScheduledPromptScheduler({
      store, runLog, cron,
      chats: { getChat() { return undefined; } },
      agents: {
        hasAgent: () => false, assertExecutorReady() {}, assertExecutionModeSelectionSupported() {},
        executionPolicy: () => 'literal', chatExecutionPolicy: () => 'literal',
      },
      preambles: { snapshot: () => ({ revision: 0, preambles: [] }) },
      inspectProject: async () => ({ kind: 'unavailable', reason: 'not-found' }),
      dispatcher: { async dispatch(prompt, scheduledFor) {
        calls.push([prompt.id, scheduledFor]);
        if (input.failDispatch) throw new Error('Synthetic\n dispatch failure');
        return { outcome: 'sent', chatId: '123', message: 'Synthetic acknowledgement' };
      } },
    });
    scheduler.onInvalidated(reason => reasons.push(reason));
    await scheduler.start();
    const snapshot = () => ({ revision: store.revision, prompts: store.list(), runLog: runLog.list() });
    const initial = snapshot();
    const snapshots = [];
    for (const step of input.steps) {
      clock = originalDate.parse(step.at);
      if (step.operation === 'fire') await jobs[step.index]!.fire();
      else if (step.operation === 'setEnabled') await scheduler.setEnabled(step);
      else if (step.operation === 'snapshot') await scheduler.snapshotAfterReconciliation();
      else scheduler.stop();
      snapshots.push(snapshot());
    }
    return { initial, snapshots, jobs: jobs.map(({ expression, stopped }) => ({ expression, stopped })), calls, reasons };
  } finally {
    globalThis.Date = originalDate;
    await fs.rm(directory, { recursive: true, force: true });
  }
}
