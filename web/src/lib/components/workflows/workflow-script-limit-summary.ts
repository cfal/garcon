import { SCRIPT_PERMISSION_KEYS, type ScriptLimit } from '$shared/script-permissions';
import { scriptLimitPreset, scriptLimitRules } from '$lib/permissions/script-limit';
import { presetLabels, scriptRuleLabels } from '$lib/components/permissions/rule-labels';
import { chatScriptValueLabel } from '$lib/components/permissions/chat-script-picker-labels';

export function workflowScriptLimitLabel(limit: ScriptLimit): string {
	return presetLabels[scriptLimitPreset(limit)]();
}

export function customScriptRuleEntries(limit: ScriptLimit): {
	selected: { label: string; value: string }[];
	deniedLabels: string[];
} {
	const selected: { label: string; value: string }[] = [];
	const deniedLabels: string[] = [];
	if (typeof limit === 'string') return { selected, deniedLabels };
	const rules = scriptLimitRules(limit);
	for (const key of SCRIPT_PERMISSION_KEYS) {
		const value = rules[key];
		if (value === 'deny') deniedLabels.push(scriptRuleLabels[key]());
		else selected.push({ label: scriptRuleLabels[key](), value: chatScriptValueLabel(value) });
	}
	return { selected, deniedLabels };
}
