import { describe, expect, it } from 'bun:test';
import {
  WORKFLOW_SIDEBAR_MAX_LINKS_PER_RUN,
  parseWorkflowSidebarRun,
} from '../workflow-sidebar-run.ts';
import { isWorkflowRunStatus, parseWorkflowRunOrigin } from '../workflow-types.ts';

class Rejected extends Error {}

function fail(field) {
  throw new Rejected(field);
}

function decode(value, path = 'run') {
  return parseWorkflowSidebarRun(value, path, fail);
}

function rejection(parse) {
  try {
    parse();
  } catch (error) {
    if (error instanceof Rejected) return error.message;
    throw error;
  }
  throw new Error('accepted');
}

const link = {
  operationId: 'run/run-synthetic/0',
  attempt: 1,
  chatId: '1700000000000001',
  attemptCount: 2,
};

function syntheticRun() {
  return {
    runId: '1785337200123460',
    name: 'Synthetic run',
    status: 'running',
    origin: { kind: 'manual' },
    definitionId: 'synthetic-definition',
    updatedAt: '2026-12-11T00:00:00.000Z',
    journalVersion: 7,
    attention: { running: 1, awaitingDecision: 2, failed: 0, unknown: 0, budgetLimited: 0 },
    hasUnresolvedAttempts: true,
    links: [{ ...link, active: true }, { operationId: 'run/run-synthetic/1', attempt: 2, chatId: '1700000000000002', attemptCount: 1 }],
    projectPath: '/repo',
    executorId: 'local',
    isArchived: false,
    isPinned: false,
    childChatIds: [],
    ownedChatIds: [],
    linksTruncated: false,
  };
}

const runKeys = [
  'projectPath', 'executorId', 'isArchived', 'isPinned', 'childChatIds', 'ownedChatIds',
  'runId', 'name', 'status', 'origin', 'definitionId', 'updatedAt', 'journalVersion',
  'attention', 'hasUnresolvedAttempts', 'links', 'linksTruncated',
];

describe('workflow sidebar run row', () => {
  it('decodes curated fields and an optional definition ID', () => {
    const decoded = decode(syntheticRun());
    expect(decoded).toEqual(syntheticRun());
    expect(Object.keys(decoded)).toEqual(runKeys);
    expect(Object.keys(decoded.attention)).toEqual([
      'running', 'awaitingDecision', 'failed', 'unknown', 'budgetLimited',
    ]);
    expect(decoded.links[0].active).toBe(true);
    expect(Object.hasOwn(decoded.links[0], 'active')).toBe(true);
    expect(decoded.links[1].active).toBeUndefined();
    expect(Object.keys(decoded.links[0])).toEqual(['active', 'operationId', 'attempt', 'chatId', 'attemptCount']);
    const draft = syntheticRun();
    delete draft.definitionId;
    const withoutDefinition = decode(draft);
    expect(withoutDefinition).toEqual(draft);
    expect(Object.hasOwn(withoutDefinition, 'definitionId')).toBe(false);
  });

  it('rejects malformed counts, booleans, statuses and timestamps', () => {
    const run = { ...syntheticRun(), links: [link] };
    for (const journalVersion of [-1, 1.5, 2 ** 53, '7', null, undefined]) {
      expect(rejection(() => decode({ ...run, journalVersion }))).toBe('run.journalVersion');
    }
    for (const key of ['running', 'awaitingDecision', 'failed', 'unknown', 'budgetLimited']) {
      for (const value of [-1, 1.5, 0x1_0000_0000, 2 ** 53, '0', null, undefined]) {
        expect(rejection(() => decode({ ...run, attention: { ...run.attention, [key]: value } })))
          .toBe(`run.attention.${key}`);
      }
      const attention = { ...run.attention };
      delete attention[key];
      expect(rejection(() => decode({ ...run, attention }))).toBe(`run.attention.${key}`);
    }
    expect(rejection(() => decode({ ...run, attention: { ...run.attention, total: 0 } })))
      .toBe('run.attention.total');
    for (const value of [undefined, null, 'false', 0]) {
      expect(rejection(() => decode({ ...run, hasUnresolvedAttempts: value })))
        .toBe('run.hasUnresolvedAttempts');
      expect(rejection(() => decode({ ...run, linksTruncated: value }))).toBe('run.linksTruncated');
    }
    for (const status of ['blocked', 'needs_attention', 'running ', undefined, null]) {
      expect(rejection(() => decode({ ...run, status }))).toBe('run.status');
    }
    for (const updatedAt of [
      '2026-12-11T00:00:00Z',
      '2026-12-11T00:00:00.000+00:00',
      '2026-13-11T00:00:00.000Z',
      'not-a-date',
      '',
      null,
      undefined,
    ]) {
      expect(rejection(() => decode({ ...run, updatedAt }))).toBe('run.updatedAt');
    }
  });

  it('validates link tuples, duplicates and the per-run link cap', () => {
    const run = { ...syntheticRun(), links: [link] };
    const withLinks = (links) => ({ ...run, links });
    for (const value of [0, -1, 1.5, 0x1_0000_0000, '1', 2 ** 53, null, undefined]) {
      expect(rejection(() => decode(withLinks([{ ...link, attempt: value }]))))
        .toBe('run.links[0].attempt');
      expect(rejection(() => decode(withLinks([{ ...link, attemptCount: value }]))))
        .toBe('run.links[0].attemptCount');
    }
    expect(rejection(() => decode(withLinks([{ ...link, active: 'yes' }])))).toBe('run.links[0].active');
    for (const value of ['sim:sim/1:1', '0000000000000000', '170000000000000a', '123', 1700000000000001, null, undefined]) {
      expect(rejection(() => decode(withLinks([{ ...link, chatId: value }])))).toBe('run.links[0].chatId');
    }
    for (const value of [null, undefined, 3]) {
      expect(rejection(() => decode(withLinks([{ ...link, operationId: value }]))))
        .toBe('run.links[0].operationId');
    }
    expect(rejection(() => decode(withLinks([{ ...link, extra: true }])))).toBe('run.links[0].extra');
    for (const field of ['operationId', 'attempt', 'chatId', 'attemptCount']) {
      const missing = { ...link };
      delete missing[field];
      expect(rejection(() => decode(withLinks([missing])))).toBe(`run.links[0].${field}`);
    }
    for (const value of [null, 'link', undefined, []]) {
      expect(rejection(() => decode(withLinks([value])))).toBe('run.links[0]');
    }
    expect(rejection(() => decode(withLinks([{}])))).toBe('run.links[0].operationId');
    for (const value of [null, {}, 'link', undefined]) {
      expect(rejection(() => decode({ ...run, links: value }))).toBe('run.links');
    }
    expect(rejection(() => decode(withLinks([link, { ...link, operationId: 'run/run-synthetic/1' }]))))
      .toBe('run.links[1].chatId');
    expect(rejection(() => decode(withLinks([link, { ...link, chatId: '1700000000000002' }]))))
      .toBe('run.links[1].attempt');
    const sameOperation = [link, { ...link, attempt: 2, chatId: '1700000000000002' }];
    expect(decode(withLinks(sameOperation)).links).toEqual(sameOperation);
    expect(WORKFLOW_SIDEBAR_MAX_LINKS_PER_RUN).toBe(32);
    const links = Array.from({ length: 33 }, (_, index) => ({
      operationId: `run/run-synthetic/${index}`,
      attempt: 1,
      chatId: String(1_700_000_000_000_000 + index),
      attemptCount: 1,
    }));
    expect(decode(withLinks(links.slice(0, 32))).links).toHaveLength(32);
    expect(rejection(() => decode(withLinks(links)))).toBe('run.links');
  });

  it('rejects extra or forbidden fields and missing required fields', () => {
    const run = syntheticRun();
    for (const extra of [
      { archived: false },
      { bundle: { entry: 'main.py', files: {} } },
      { inputs: {} },
      { createdAt: '2026-12-11T00:00:00.000Z' },
      { revision: 1 },
    ]) {
      expect(rejection(() => decode({ ...run, ...extra }))).toMatch(/^run\.[A-Za-z]+$/);
    }
    for (const value of [null, undefined, 'run', 7, []]) {
      expect(rejection(() => decode(value))).toBe('run');
    }
    expect(rejection(() => decode({ ...run, definitionId: null }))).toBe('run.definitionId');
    expect(rejection(() => decode({ ...run, definitionId: 1 }))).toBe('run.definitionId');
    expect(rejection(() => decode({ ...run, attention: undefined }))).toBe('run.attention');
    for (const field of runKeys.filter((key) => key !== 'definitionId')) {
      const missing = { ...run };
      delete missing[field];
      expect(rejection(() => decode(missing))).toMatch(new RegExp(`^run\\.${field}`));
    }
  });

  it('validates owned and child chat membership', () => {
    const run = {
      ...syntheticRun(),
      childChatIds: ['1700000000000001'],
      ownedChatIds: ['1700000000000001', '1700000000000002'],
    };
    expect(decode(run)).toEqual(run);
    for (const value of [null, ['invalid'], ['1700000000000001', '1700000000000001'], 'chat', undefined]) {
      for (const field of ['ownedChatIds', 'childChatIds']) {
        expect(rejection(() => decode({ ...run, [field]: value }))).toMatch(new RegExp(`^run\\.${field}`));
      }
    }
    expect(rejection(() => decode({ ...run, ownedChatIds: [] }))).toBe('run.ownedChatIds');
    const detached = { ...run, childChatIds: [] };
    expect(decode(detached)).toEqual(detached);
  });

  it('accepts u32 maximums and every run status', () => {
    const run = {
      ...syntheticRun(),
      status: 'completed',
      journalVersion: 0x1f_ffff_ffff_ffff,
      attention: { running: 0xffff_ffff, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
      hasUnresolvedAttempts: false,
      links: [{ operationId: 'run/run-u32/0', attempt: 0xffff_ffff, chatId: '1700000000000001', attemptCount: 0xffff_ffff }],
    };
    expect(decode(run)).toEqual(run);
    for (const status of ['running', 'awaiting-decision', 'needs-attention', 'completed', 'failed', 'stopped', 'abandoned']) {
      expect(isWorkflowRunStatus(status)).toBe(true);
      expect(decode({ ...syntheticRun(), status }).status).toBe(status);
    }
    for (const status of ['active', 'Running', 'running ', '', undefined, null, 1, 'constructor', 'toString']) {
      expect(isWorkflowRunStatus(status)).toBe(false);
    }
  });
});

describe('workflow run origin', () => {
  const parse = (origin) => () => parseWorkflowRunOrigin(origin, 'origin', fail);

  it('round-trips both origins', () => {
    for (const origin of [
      { kind: 'manual' },
      { kind: 'schedule', scheduleId: 'schedule-a', slotUtc: '2026-12-10T09:00:00.000Z' },
    ]) {
      expect(parseWorkflowRunOrigin(origin, 'origin', fail)).toEqual(origin);
    }
  });

  it('reports the first malformed origin field', () => {
    for (const [origin, field] of [
      [undefined, 'origin'],
      [null, 'origin'],
      [[], 'origin'],
      ['manual', 'origin'],
      [{}, 'origin.kind'],
      [{ kind: 'unknown' }, 'origin.kind'],
      [{ kind: 'manual', scheduleId: 'schedule-a' }, 'origin.scheduleId'],
      [{ kind: 'manual', extra: true }, 'origin.extra'],
      [{ kind: 'schedule' }, 'origin.scheduleId'],
      [{ kind: 'schedule', scheduleId: 'schedule-a' }, 'origin.slotUtc'],
      [{ kind: 'schedule', scheduleId: 'schedule-a', slotUtc: '2026-12-10T09:00:00.000Z', extra: true }, 'origin.extra'],
      [{ kind: 'schedule', scheduleId: 1, slotUtc: '2026-12-10T09:00:00.000Z' }, 'origin.scheduleId'],
    ]) {
      expect(rejection(parse(origin))).toBe(field);
    }
  });
});
