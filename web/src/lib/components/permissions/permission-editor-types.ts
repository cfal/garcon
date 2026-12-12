export interface PermissionOption<Value extends string> {
	value: Value;
	label: string;
}

export interface PermissionSelection<Value extends string> {
	value: Value;
	options: readonly PermissionOption<Value>[];
}

export interface PermissionEditorGroup<Rule extends string, Value extends string> {
	id: string;
	label: string;
	rows: readonly PermissionEditorRow<Rule, Value>[];
}

export interface PermissionEditorRow<Rule extends string, Value extends string> {
	id: Rule;
	label: string;
	effective: string;
	selection?: PermissionSelection<Value>;
	lockReason?: string;
}

export interface PermissionGroupLabels<Rule extends string> {
	id: string;
	label: () => string;
	rows: Readonly<Partial<Record<Rule, () => string>>>;
}

export function permissionEditorGroups<Rule extends string, Value extends string>(
	groups: readonly PermissionGroupLabels<Rule>[],
	describe: (id: Rule) => Omit<PermissionEditorRow<Rule, Value>, 'id' | 'label'>,
): PermissionEditorGroup<Rule, Value>[] {
	return groups.map((group) => ({
		id: group.id,
		label: group.label(),
		rows: (Object.entries(group.rows) as [Rule, () => string][]).map(([id, label]) => ({
			id,
			label: label(),
			...describe(id),
		})),
	}));
}
