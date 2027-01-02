import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Preamble } from '$shared/preambles';
import { createListSort, type SortState } from '../list-sort.js';
import { setFormatLocale } from '../format-locale.js';
import { LOCAL_STORAGE_KEYS } from '../local-persistence.js';
import { createPreambleSort } from '../../components/preambles/preamble-sort.js';
import { createScheduleSort } from '../../components/scheduled-prompts/schedule-sort.js';
import {
	scheduledPromptTargetLabel,
	type ScheduledPromptView,
} from '../../components/scheduled-prompts/scheduled-prompt-view.js';

const storage = vi.hoisted(() => ({ data: {} as Record<string, string> }));
vi.mock('../local-persistence.js', async (importOriginal) => {
	const actual = await importOriginal<typeof import('../local-persistence.js')>();
	return {
		...actual,
		getLocalStorageItem: (key: string) => storage.data[key] ?? null,
		setLocalStorageItem: (key: string, value: string) => {
			storage.data[key] = value;
		},
		removeLocalStorageItem: (key: string) => {
			delete storage.data[key];
		},
	};
});

interface Row {
	id: string;
	name: string;
	alias: string | null;
	at: number | null;
	on: number | null;
}
const rows: Row[] = [
	{ id: 'a', name: 'alpha 10', alias: 'zeta', at: 200, on: 1 },
	{ id: 'b', name: 'Beta 2', alias: null, at: null, on: null },
	{ id: 'c', name: 'alpha 2', alias: 'alpha', at: 300, on: 0 },
	{ id: 'd', name: 'gamma', alias: 'alpha', at: 100, on: 0 },
];

const initialOf = (store: { subscribe: (run: (v: SortState | null) => void) => () => void }) => {
	let value: SortState | null = null;
	const unsub = store.subscribe((v) => {
		value = v;
	});
	unsub();
	return value;
};

const preDefaults = { name: 'asc', alias: 'asc', automatic: 'desc', updatedAt: 'desc' };
const schedDefaults = {
	name: 'asc',
	target: 'asc',
	nextRun: 'asc',
	lastRun: 'desc',
	active: 'desc',
};

describe('list-sort helper', () => {
	beforeEach(() => {
		setFormatLocale('en');
		for (const k of Object.keys(storage.data)) delete storage.data[k];
	});

	it('cycles every Snippets and Scheduled column through its useful direction, reverse and own order, removing storage', () => {
		for (const [ctrl, defaults, storageKey] of [
			[createPreambleSort(() => null), preDefaults, LOCAL_STORAGE_KEYS.preamblesSort],
			[createScheduleSort(), schedDefaults, LOCAL_STORAGE_KEYS.scheduledPromptsSort],
		] as const) {
			expect(initialOf(ctrl)).toBeNull();
			for (const [key, dir] of Object.entries(defaults)) {
				const other = dir === 'asc' ? 'desc' : 'asc';
				ctrl.toggle(key);
				expect(initialOf(ctrl)).toEqual({ key, direction: dir });
				expect(JSON.parse(storage.data[storageKey] ?? 'null')).toEqual({ key, direction: dir });
				ctrl.toggle(key);
				expect(initialOf(ctrl)).toEqual({ key, direction: other });
				ctrl.toggle(key);
				expect(initialOf(ctrl)).toBeNull();
				expect(storage.data[storageKey]).toBeUndefined();
			}
		}
	});

	it('reads only known keys and valid directions from storage on creation', () => {
		storage.data[LOCAL_STORAGE_KEYS.preamblesSort] = '{"key":"name","direction":"asc"}';
		const ok = createListSort<Row>(
			LOCAL_STORAGE_KEYS.preamblesSort,
			{ name: 'asc' },
			(r) => r.name,
		);
		expect(initialOf(ok)).toEqual({ key: 'name', direction: 'asc' });
		for (const bad of [
			'{"key":"other","direction":"asc"}',
			'{"key":"name","direction":"x"}',
			'bad',
			'',
			'null',
			'[]',
		]) {
			storage.data[LOCAL_STORAGE_KEYS.preamblesSort] = bad;
			const c = createListSort<Row>(
				LOCAL_STORAGE_KEYS.preamblesSort,
				{ name: 'asc' },
				(r) => r.name,
			);
			expect(initialOf(c)).toBeNull();
		}
	});

	it('sorts numeric case-insensitively, keeps missing last both ways and equal values in own order without mutating input', () => {
		const c = createListSort<Row>(
			LOCAL_STORAGE_KEYS.preamblesSort,
			{ name: 'asc', alias: 'asc', at: 'desc', on: 'desc' },
			(r, key) =>
				key === 'name' ? r.name : key === 'alias' ? r.alias : key === 'at' ? r.at : r.on,
		);
		const ids = (key: string, direction: 'asc' | 'desc') =>
			c.sort(rows, { key, direction }).map((r) => r.id);
		expect(ids('name', 'asc')).toEqual(['c', 'a', 'b', 'd']);
		expect(ids('name', 'desc')).toEqual(['d', 'b', 'a', 'c']);
		expect(ids('alias', 'asc')).toEqual(['c', 'd', 'a', 'b']);
		expect(ids('alias', 'desc')).toEqual(['a', 'c', 'd', 'b']);
		expect(ids('at', 'desc')).toEqual(['c', 'a', 'd', 'b']);
		expect(ids('at', 'asc')).toEqual(['d', 'a', 'c', 'b']);
		expect(c.sort(rows, { key: 'on', direction: 'asc' }).map((r) => r.id)).toEqual([
			'c',
			'd',
			'a',
			'b',
		]);
		const frozen: readonly Row[] = rows;
		expect(c.sort(frozen, null)).toBe(rows);
	});

	it('computes sort values once per entry', () => {
		const valueOf = vi.fn((r: Row, key: string) => (key === 'name' ? r.name : r.at));
		const c = createListSort<Row>(LOCAL_STORAGE_KEYS.preamblesSort, { name: 'asc' }, valueOf);
		c.sort(rows, { key: 'name', direction: 'asc' });
		expect(valueOf).toHaveBeenCalledTimes(rows.length);
	});

	it('sorts Snippets Automatic by switch state with By hand and missing alias last in both directions', () => {
		const manualId = '5bdf6aa6-6abe-4e97-8e40-be733a45c340';
		const mk = (id: string, enabled: boolean, shortName?: string) =>
			({
				id,
				title: id,
				enabled,
				snippetShortName: shortName,
				content: 'body',
				updatedAt: '2026-01-01T00:00:00.000Z',
			}) as unknown as Preamble;
		const manual = { ...mk(manualId, true), builtIn: true } as Preamble;
		const off = mk('off1', false);
		const err = mk('err1', true);
		const noAlias = mk('no1', true);
		const on = mk('ok1', true, 'a-alias');
		const list = [manual, off, err, noAlias, on];
		const c = createPreambleSort(() => ({ textErrors: { err1: 'broken' } }));
		const ids = (key: string, direction: 'asc' | 'desc') =>
			c.sort(list, { key, direction }).map((p) => p.id);
		expect(ids('automatic', 'desc')).toEqual(['no1', 'ok1', 'off1', 'err1', manualId]);
		expect(ids('automatic', 'asc')).toEqual(['off1', 'err1', 'no1', 'ok1', manualId]);
		expect(ids('alias', 'asc')).toEqual(['ok1', manualId, 'off1', 'err1', 'no1']);
		expect(ids('alias', 'desc')).toEqual(['ok1', manualId, 'off1', 'err1', 'no1']);
	});

	it('keeps Scheduled paused nextRun and never-run lastRun last in both directions and sorts target by shown label', () => {
		const sched = createScheduleSort();
		const view = (
			id: string,
			enabled: boolean,
			nextRunAt: string | null,
			lastAt: string | null,
			target: unknown,
		) =>
			({
				prompt: { id, enabled, schedule: { type: 'once', nextRunAt }, target },
				lastRun: lastAt ? { at: lastAt, outcome: 'sent' } : undefined,
				title: id,
				chat: undefined,
			}) as unknown as ScheduledPromptView;
		const v1 = view('v1', true, '2026-05-01T00:00:00.000Z', '2026-04-01T00:00:00.000Z', {
			type: 'new-chat',
			projectPath: '/x/zeta',
		});
		const paused = view('paused', false, '2026-05-02T00:00:00.000Z', '2026-04-02T00:00:00.000Z', {
			type: 'new-chat',
			projectPath: '/x/alpha',
		});
		const never = view('never', true, '2026-05-03T00:00:00.000Z', null, {
			type: 'new-chat',
			projectPath: '/x/beta',
		});
		const list = [v1, paused, never];
		const ids = (key: string, direction: 'asc' | 'desc') =>
			sched.sort(list, { key, direction }).map((v) => v.prompt.id);
		expect(ids('nextRun', 'asc')).toEqual(['v1', 'never', 'paused']);
		expect(ids('nextRun', 'desc')).toEqual(['never', 'v1', 'paused']);
		expect(ids('lastRun', 'asc')).toEqual(['v1', 'paused', 'never']);
		expect(ids('lastRun', 'desc')).toEqual(['paused', 'v1', 'never']);
		const byTargetAsc = ids('target', 'asc').map((id) =>
			scheduledPromptTargetLabel(list.find((v) => v.prompt.id === id)!),
		);
		const coll = new Intl.Collator('en', { numeric: true, sensitivity: 'base' });
		expect(byTargetAsc).toEqual([...byTargetAsc].sort((a, b) => coll.compare(a, b)));
	});
});
