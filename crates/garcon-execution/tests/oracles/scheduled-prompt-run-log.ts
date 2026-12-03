import { ScheduledPromptRunLog, type ScheduledPromptRunRecord } from '../../../../legacy/server/controller/scheduled-prompts/run-log.ts';

export function runLogEntries(count: number, tail: ScheduledPromptRunRecord[]) {
  const log = new ScheduledPromptRunLog();
  const at = new Date('2030-01-01T00:00:00.000Z');
  for (let index = 0; index < count; ++index) {
    log.append({
      source: { scheduledPromptId: 'repeat', promptLabel: 'Continue the work' },
      outcome: 'sent', chatId: '123', message: `entry\n${index}`,
    }, at);
  }
  for (const record of tail) log.append(record, at);
  const list = log.list();
  if (list[0]) list[0].message = 'mutated';
  return log.list();
}
