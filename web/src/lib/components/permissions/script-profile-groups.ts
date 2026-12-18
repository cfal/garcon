import type {
	ScriptPermissionKey,
	ScriptPermissionValue,
	ScriptProfileRules,
} from '$shared/script-permissions';
import type { PermissionEditorGroup } from './permission-editor-types';
import { scriptDefaultGroups } from './script-permission-editor';

export function readOnlyScriptProfileGroups(
	rules: ScriptProfileRules,
): PermissionEditorGroup<ScriptPermissionKey, ScriptPermissionValue>[] {
	return scriptDefaultGroups(rules).map((group) => ({
		...group,
		rows: group.rows.map((row) => ({
			id: row.id,
			label: row.label,
			effective: row.effective,
		})),
	}));
}
