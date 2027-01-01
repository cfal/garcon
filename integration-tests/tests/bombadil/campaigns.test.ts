import { expect, test } from 'bun:test';
import { runBombadilCampaign } from '../../support/bombadil-fixture.js';
import { terminalOutcomesMatch } from '../../bombadil/settlement.js';
import { DESKTOP_VIEWPORT, PHONE_VIEWPORT } from '../../bombadil/campaign-catalog.js';
import { AgentRunFailedMessage, AgentRunFinishedMessage } from '../../../contract/ws-events.js';

test('seeded navigation preserves canonical transcripts and dispatch counts', () => runBombadilCampaign({ campaign: 'navigation', viewport: DESKTOP_VIEWPORT, seconds: 35 }), 180_000);
test('click and Enter each dispatch exactly one committed turn', () => runBombadilCampaign({ campaign: 'submission', viewport: DESKTOP_VIEWPORT, seconds: 35 }), 180_000);
test('held output survives reload; queue edits and removal precede targeted Stop', () => runBombadilCampaign({ campaign: 'queue', viewport: DESKTOP_VIEWPORT, seconds: 60 }), 180_000);
test('production Svelte assets remain usable with instrumentation', () => runBombadilCampaign({ campaign: 'navigation', instrument: true, viewport: DESKTOP_VIEWPORT, seconds: 35 }), 180_000);
test('active turn survives chat switches, draft edits, queue edits, Stop and reload on desktop', () => runBombadilCampaign({ campaign: 'active', viewport: DESKTOP_VIEWPORT, seconds: 40 }), 180_000);
test('active turn survives chat switches, draft edits, queue edits, Stop and reload on phone viewport', () => runBombadilCampaign({ campaign: 'active', viewport: PHONE_VIEWPORT, seconds: 45 }), 180_000);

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
