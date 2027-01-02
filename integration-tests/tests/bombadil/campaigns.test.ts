import { expect, test } from 'bun:test';
import { runBombadilCampaign } from '../../support/bombadil-fixture.js';
import { terminalOutcomesMatch } from '../../bombadil/settlement.js';
import { campaignCases } from '../../bombadil/campaign-catalog.js';
import { AgentRunFailedMessage, AgentRunFinishedMessage } from '../../../contract/ws-events.js';

for (const { title, timeoutMs, ...options } of campaignCases) {
  test(title, () => runBombadilCampaign(options), timeoutMs);
}

test('settlement rejects missing, duplicate, wrong-turn and failed-after-reply terminals', () => {
  const expected = [{ chatId: 'chat', turnId: 'turn', outcome: 'finished' as const }];
  const finished = new AgentRunFinishedMessage('chat', 0, 'turn', undefined, undefined, 'finished');
  const otherFinished = new AgentRunFinishedMessage('chat', 0, 'other-turn', undefined, undefined, 'finished');
  const failed = new AgentRunFailedMessage('chat', 'Failure after reply', 'turn');
  const otherFailed = new AgentRunFailedMessage('chat', 'Unmatched failure', 'other-turn');
  const interrupted = new AgentRunFinishedMessage('chat', 0, 'turn', undefined, undefined, 'interrupted');
  expect(terminalOutcomesMatch(expected, [finished])).toBe(true);
  expect(terminalOutcomesMatch(expected, [])).toBe(false);
  expect(terminalOutcomesMatch(expected, [finished, finished])).toBe(false);
  expect(terminalOutcomesMatch(expected, [finished, otherFinished])).toBe(false);
  expect(terminalOutcomesMatch([...expected, ...expected], [finished, otherFailed])).toBe(false);
  expect(terminalOutcomesMatch(expected, [failed])).toBe(false);
  expect(terminalOutcomesMatch(expected, [otherFinished])).toBe(false);
  expect(terminalOutcomesMatch(expected, [interrupted])).toBe(false);
});
