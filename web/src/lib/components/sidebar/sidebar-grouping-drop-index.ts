export interface GroupingRowBounds {
	top: number;
	height: number;
}

export function clampGroupingOffset(
	rows: readonly GroupingRowBounds[],
	index: number,
	offset: number,
): number {
	const row = rows[index];
	const last = rows[rows.length - 1];
	const min = rows[0].top - row.top;
	const max = last.top + last.height - row.top - row.height;
	return Math.min(max, Math.max(min, offset));
}

export function groupingDropIndex(
	rows: readonly GroupingRowBounds[],
	index: number,
	offset: number,
): number {
	const top = rows[index].top + offset;
	const bottom = top + rows[index].height;
	return rows.reduce((target, row, position) => {
		const center = row.top + row.height / 2;
		if (position < index && top < center) return target - 1;
		if (position > index && bottom > center) return target + 1;
		return target;
	}, index);
}
