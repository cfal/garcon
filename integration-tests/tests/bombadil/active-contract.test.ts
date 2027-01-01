import { expect, test } from 'bun:test';
import { buildActiveSteps, ACTIVE_STEP_COUNT, type StepSnapshot } from '../../bombadil/active.js';
import { draftStorageKey, readDraftMap } from '../../bombadil/browser.js';
import { draftsMatch } from '../../bombadil/properties.js';
import { terminalOutcomesComplete } from '../../bombadil/settlement.js';
import { CAMPAIGN_IDS, DESKTOP_VIEWPORT, PHONE_VIEWPORT, campaignCases } from '../../bombadil/campaign-catalog.js';
import { AgentRunFailedMessage, AgentRunFinishedMessage } from '../../../contract/ws-events.js';

test('active campaign steps match the declared exploration stage and ship both desktop and phone cases', () => {
  const steps = buildActiveSteps({
    chatA: 'a', chatB: 'b',
    checkpoint: () => 'Wait', prepareReload: () => 'Reload', scroll: () => 'Wait',
    actOn: () => 'Wait', typeStep: () => (_snapshot: StepSnapshot, _next: number) => ['Wait'],
  });
  expect(steps.length).toBe(ACTIVE_STEP_COUNT);
  expect(CAMPAIGN_IDS).toContain('active');
  const activeCases = campaignCases.filter(entry => entry.campaign === 'active');
  expect(activeCases.map(entry => entry.viewport)).toEqual([DESKTOP_VIEWPORT, PHONE_VIEWPORT]);
  expect(activeCases.map(entry => entry.viewport.width)).toEqual([1440, 390]);
  for (const entry of activeCases) {
    expect(entry.seconds).toBeGreaterThan(0);
    expect(entry.seconds).toBeLessThanOrEqual(60);
  }
});

test('draft map reading and draftsMatch catch lost, wrong and extra drafts', () => {
  const values = new Map<string, string>([
    ['chat_draft_17001', 'alpha draft'], ['other_key', 'ignore'], ['chat_draft_17002', 'bravo draft'],
  ]);
  const fakeStorage = {
    length: values.size,
    key: (index: number) => [...values.keys()][index] ?? null,
    getItem: (key: string) => values.get(key) ?? null,
  };
  expect(draftStorageKey('17001')).toBe('chat_draft_17001');
  const drafts = readDraftMap(fakeStorage);
  expect(drafts).toEqual({ '17001': 'alpha draft', '17002': 'bravo draft' });
  expect(draftsMatch(drafts, { '17001': 'alpha draft', '17002': 'bravo draft' })).toBe(true);
  expect(draftsMatch({ '17001': 'alpha draft' }, { '17001': 'alpha draft', '17002': 'bravo draft' })).toBe(false);
  expect(draftsMatch({ '17001': '', '17002': 'bravo draft' }, { '17001': 'alpha draft', '17002': 'bravo draft' })).toBe(false);
  expect(draftsMatch({ ...drafts, extra: 'stale' }, { '17001': 'alpha draft', '17002': 'bravo draft' })).toBe(false);
  expect(draftsMatch(undefined, {})).toBe(false);
});

test('terminal completeness rejects missing, duplicate, failed and unexpected terminal events', () => {
  const known = [
    { chatId: 'a', turnId: 'seed-1', outcome: 'finished' as const },
    { chatId: 'a', turnId: 'held', outcome: 'interrupted' as const },
  ];
  const base = [
    new AgentRunFinishedMessage('a', 0, 'seed-1', undefined, undefined, 'finished'),
    new AgentRunFinishedMessage('a', 0, 'held', undefined, undefined, 'interrupted'),
    new AgentRunFinishedMessage('a', 0, 'queued-turn', undefined, undefined, 'finished'),
  ];
  expect(terminalOutcomesComplete(known, 3, { chatId: 'a', count: 1 }, base)).toBe(true);
  expect(terminalOutcomesComplete(known, 3, { chatId: 'a', count: 1 }, base.slice(0, 2))).toBe(false);
  expect(terminalOutcomesComplete(known, 3, { chatId: 'a', count: 1 }, [...base, base[0]!])).toBe(false);
  expect(terminalOutcomesComplete(known, 3, { chatId: 'a', count: 1 }, [...base.slice(0, 2), new AgentRunFailedMessage('a', 'failed', 'queued-turn')])).toBe(false);
  expect(terminalOutcomesComplete(known, 3, { chatId: 'a', count: 1 }, [...base.slice(0, 2), new AgentRunFinishedMessage('b', 0, 'queued-turn', undefined, undefined, 'finished')])).toBe(false);
  expect(terminalOutcomesComplete(known, 3, { chatId: 'a', count: 1 }, [...base.slice(0, 2), new AgentRunFinishedMessage('a', 0, 'queued-turn', undefined, undefined, 'interrupted')])).toBe(false);
});
