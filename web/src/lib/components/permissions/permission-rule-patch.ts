import type { PermissionEditorGroup, PermissionEditorRow } from './permission-editor-types';

export function filterRules<R extends string, V extends string>(
	groups: readonly PermissionEditorGroup<R, V>[],
	baseline: readonly PermissionEditorGroup<R, V>[] | undefined,
	query: string,
	changedOnly: boolean,
) {
	const saved = new Map(
		baseline?.flatMap((group) => group.rows.map((row) => [row.id, row.selection?.value] as const)),
	);
	const term = query.trim().toLowerCase();
	let count = 0;
	const visible = groups
		.map((group) => ({
			...group,
			rows: group.rows.filter((row) => {
				const changed = !!row.selection && row.selection.value !== saved.get(row.id);
				if (changed) count++;
				return (
					(!changedOnly || changed) &&
					[group.id, group.label, row.id, row.label].some((text) =>
						text.toLowerCase().includes(term),
					)
				);
			}),
		}))
		.filter((group) => group.rows.length);
	return { visible, count };
}

export function rulePatch<R extends string, V extends string>(
	rows: readonly PermissionEditorRow<R, V>[],
	value: V,
) {
	const patch: Partial<Record<R, V>> = {};
	const previous: Partial<Record<R, V>> = {};
	let locked = 0;
	let unsupported = 0;
	let equal = 0;
	const ids: R[] = [];
	for (const { id, selection, lockReason } of rows) {
		if (!selection || lockReason) locked++;
		else if (!selection.options.some((option) => option.value === value)) unsupported++;
		else if (selection.value === value) equal++;
		else {
			ids.push(id);
			patch[id] = value;
			previous[id] = selection.value;
		}
	}
	return {
		patch,
		previous,
		ids,
		value,
		changed: ids.length,
		skipped: rows.length - ids.length,
		locked,
		unsupported,
		equal,
	};
}

export function bulkChoices<R extends string, V extends string>(
	rows: readonly PermissionEditorRow<R, V>[],
) {
	const choices = new Map(
		rows.flatMap(
			(row) => row.selection?.options.map((option) => [option.value, option.label] as const) ?? [],
		),
	);
	return Array.from(choices, ([value, label]) => ({ label, ...rulePatch(rows, value) }));
}

export function canRestore<R extends string, V extends string>(
	groups: readonly PermissionEditorGroup<R, V>[],
	change: ReturnType<typeof rulePatch<R, V>>,
) {
	const rows = new Map(groups.flatMap((group) => group.rows.map((row) => [row.id, row] as const)));
	return change.ids.every((id) => {
		const row = rows.get(id);
		return (
			!row?.lockReason &&
			row?.selection?.value === change.value &&
			row.selection.options.some((option) => option.value === change.previous[id])
		);
	});
}
