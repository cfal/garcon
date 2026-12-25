import { expect, it, vi } from 'vitest';
import { VirtualListTransaction } from '../virtual-list-transaction';
import { VirtualListDomDriver } from '../virtual-list-dom-driver';
import type { VirtualTransactionRecord } from '../virtual-list-types';
import { TestEnvironment } from './virtual-list-test-harness';

function setup() {
	const environment = new TestEnvironment();
	const records: VirtualTransactionRecord[] = [];
	const publish = vi.fn();
	const list = new VirtualListTransaction({
		environment,
		getOverscan: () => 1.9,
		getMeasurementAnchor: () => 'geometric',
		publish,
		onTransaction: (record) => records.push(record),
	});
	const driver = new VirtualListDomDriver({
		environment,
		initialViewportSize: 60,
		shouldMeasureMount: () => false,
		onMount: (rows) => list.measure(rows, 'mount'),
		onResize: (rows) => list.observeSizes(rows),
		onViewportResize: () => list.viewportChanged(true),
		onScroll: () => list.scrolled(),
		onUserIntent: () => list.cancelOwnedScroll(),
	});
	const viewport = document.createElement('div');
	const sizer = document.createElement('div');
	Object.defineProperties(viewport, { clientHeight: { value: 60 }, scrollHeight: { value: 220 } });
	sizer.getBoundingClientRect = () => new DOMRect(0, 20 - viewport.scrollTop, 100, 200);
	list.attachDriver(driver);
	driver.viewport(viewport);
	driver.sizer(sizer);
	environment.flushMicrotasks();
	const keys = ['a', 'b', 'c', 'd', 'e'];
	const estimates = keys.map(() => 40);
	list.apply({ kind: 'update', keys, estimates, anchor: { kind: 'none' } });
	return { environment, list, records, viewport, publish, keys, estimates };
}

it('rejects an appended duplicate of a retained key without disturbing a pending target', () => {
	const { list, keys, estimates, records, environment, viewport } = setup();
	list.scrollToEnd();
	const before = list.snapshot;
	list.apply({ kind: 'replace-surface', keys: [...keys, 'a'], estimates: [...estimates, 0] });
	expect(records.at(-1)).toMatchObject({ rejectionReason: 'duplicate-key', published: false });
	expect(list.snapshot).toBe(before);
	environment.flushMicrotasks();
	expect(viewport.scrollTop).toBe(160);
});

it('accumulates relative moves from a pending centered item and commits once', () => {
	const { list, environment, viewport, records } = setup();
	list.scrollToIndex(2, 'center');
	list.scrollBy(15);
	expect(list.viewportPosition?.logicalOffset).toBe(85);
	expect(viewport.scrollTop).toBe(0);
	environment.flushMicrotasks();
	expect(viewport.scrollTop).toBe(105);
	expect(records.filter((record) => record.scrollWrites)).toHaveLength(1);
	expect(list.ownsScroll).toBe(true);
	environment.flushFrames();
	expect(list.ownsScroll).toBe(false);
});

it('clamps pending offsets and rounds overscan down at both edges', () => {
	const { list } = setup();
	list.scrollBy(500);
	expect(list.viewportPosition?.logicalOffset).toBe(140);
	expect(list.snapshot.overscanRange).toEqual({ startIndex: 2, endIndex: 4 });
	list.scrollBy(-500);
	expect(list.viewportPosition?.logicalOffset).toBe(0);
	expect(list.snapshot.overscanRange).toEqual({ startIndex: 0, endIndex: 2 });
});

it('counts invalid and removed measurements once while accepting zero height', () => {
	const { list, records, viewport } = setup();
	list.measure(
		[
			{ key: 'a', size: 0, element: viewport },
			{ key: 'gone', size: 9, element: viewport },
			{ key: 'b', size: Infinity, element: viewport },
			{ key: 'c', size: -1, element: viewport },
		],
		'resize',
	);
	expect(records.at(-1)?.ignoredEntries).toBe(3);
	expect(list.snapshot.sizerSize).toBe(160);
	list.measure([{ key: 'a', size: 1, element: viewport }], 'resize');
	expect(records.at(-1)?.ignoredEntries).toBe(0);
});

it('cancels a pending end write on suspension and resumes at an explicit anchor', () => {
	const { list, environment, viewport } = setup();
	list.scrollToEnd();
	list.suspend();
	environment.flushMicrotasks();
	expect(viewport.scrollTop).toBe(0);
	expect(list.scrollToStart().kind).toBe('not-ready');
	list.resume({ kind: 'anchor', key: 'c', viewportOffset: 12 });
	environment.flushMicrotasks();
	expect(viewport.scrollTop).toBe(88);
});

it('discards queued layout, writes and late measurements after destruction', () => {
	const { list, environment, viewport, publish } = setup();
	list.scrollToEnd();
	list.refreshLayout();
	publish.mockClear();
	list.destroy();
	list.measure([{ key: 'a', element: viewport, size: 99 }], 'resize');
	environment.flushMicrotasks();
	expect(viewport.scrollTop).toBe(0);
	expect(publish).not.toHaveBeenCalled();
	expect(list.geometry.measuredSize('a')).toBeUndefined();
});
