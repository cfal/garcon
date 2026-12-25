import { describe, expect, it } from 'vitest';
import { clampGroupingOffset, groupingDropIndex } from '../sidebar-grouping-drop-index';

const rows = [
	{ top: 0, height: 44 },
	{ top: 44, height: 88 },
	{ top: 132, height: 44 },
];

describe('grouping drop position', () => {
	it.each([
		[0, 0, 0],
		[0, 43, 0],
		[0, 45, 1],
		[0, 111, 2],
		[1, 22, 1],
		[1, 23, 2],
		[1, -23, 0],
		[2, -43, 2],
		[2, -45, 1],
		[2, -111, 0],
	])('moves row %i by %ipx to position %i', (index, offset, expected) => {
		expect(groupingDropIndex(rows, index, offset)).toBe(expected);
	});

	it('keeps every row inside the list while reaching both ends', () => {
		for (const index of rows.keys()) {
			const top = clampGroupingOffset(rows, index, -1000);
			const bottom = clampGroupingOffset(rows, index, 1000);
			expect(rows[index].top + top).toBe(0);
			expect(rows[index].top + rows[index].height + bottom).toBe(176);
			expect(groupingDropIndex(rows, index, top)).toBe(0);
			expect(groupingDropIndex(rows, index, bottom)).toBe(2);
		}
	});
});
