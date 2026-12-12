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
	rows: readonly {
		id: Rule;
		label: string;
		effective: string;
		selection?: PermissionSelection<Value>;
		lockReason?: string;
	}[];
}
