import { expect, test } from 'bun:test';
import { buildActiveSteps, ACTIVE_STEP_COUNT, type StepSnapshot } from '../../bombadil/active.js';
import { readDraftMap } from '../../bombadil/browser.js';
import { draftsMatch } from '../../bombadil/properties.js';
import { DESKTOP_VIEWPORT, PHONE_VIEWPORT, campaignCases } from '../../bombadil/campaign-catalog.js';

const steps = buildActiveSteps({
  chatA: 'a', chatB: 'b',
  checkpoint: () => 'Reload', prepareReload: () => 'Reload', scroll: () => 'Wait',
  actOn: () => 'Wait', typeStep: () => () => ['Wait'],
});

test('active campaign steps match the declared exploration stage and ship both desktop and phone cases', () => {
  expect(steps.length).toBe(ACTIVE_STEP_COUNT);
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
  const drafts = readDraftMap(fakeStorage);
  expect(drafts).toEqual({ '17001': 'alpha draft', '17002': 'bravo draft' });
  expect(draftsMatch(drafts, { '17001': 'alpha draft', '17002': 'bravo draft' })).toBe(true);
  expect(draftsMatch({ '17001': 'alpha draft' }, { '17001': 'alpha draft', '17002': 'bravo draft' })).toBe(false);
  expect(draftsMatch({ '17001': '', '17002': 'bravo draft' }, { '17001': 'alpha draft', '17002': 'bravo draft' })).toBe(false);
  expect(draftsMatch({ ...drafts, extra: 'stale' }, { '17001': 'alpha draft', '17002': 'bravo draft' })).toBe(false);
  expect(draftsMatch(undefined, {})).toBe(false);
});

test('the active campaign waits for an empty composer in the other chat and the reply in its own', () => {
  const snapshot: StepSnapshot = {
    stage: 0, ready: true, chatId: 'b', documentWsOpen: true, composer: '', editor: '', focused: '', composerSelected: false,
    editorSelected: false, queueText: '', queues: [], controls: ['send'], scrollChanges: 1, documents: 2, reloadBaseline: 1,
    drafts: { a: 'draftAlphaFinal', b: 'draftBravo' }, panels: [],
  };
  const otherChat = steps[5]!;
  expect(otherChat(snapshot, 6)).toEqual(['Reload']);
  expect(otherChat({ ...snapshot, composer: 'draftAlpha' }, 6)).toEqual(['Wait']);
  const settled = { ...snapshot, chatId: 'a', composer: 'draftAlphaFinal' };
  const text = 'echo:activeheld activeedited';
  expect(steps.at(-1)!({ ...settled, panels: [{ chatId: 'a', text }] }, 27)).toEqual(['Reload']);
  expect(steps.at(-1)!({ ...settled, panels: [{ chatId: 'b', text }] }, 27)).toEqual(['Wait']);
});
