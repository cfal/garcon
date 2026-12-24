import { describe, expect, it } from 'vitest';
import {
	SCRIPT_PERMISSION_KEYS,
	scriptPreset,
	type ScriptPermissionValue,
} from '$shared/script-permissions';
import {
	chatScriptPickerChoice,
	customScriptDraft,
	customScriptSelection,
	effectiveScriptValue,
	narrowScriptValue,
	sameChatScriptPermissions,
	sameEffectiveScriptPolicy,
} from '../chat-script-picker';
import { scriptPolicyFixture } from '../../../../test/script-policy';

function policy(value: ScriptPermissionValue) {
	return scriptPolicyFixture(value);
}

describe('chat script picker model', () => {
	it('keeps selected and effective values distinct until Custom is applied', () => {
		const ceiling = policy('allow');
		ceiling.rules.read_chats = { value: 'deny' };
		ceiling.rules.run_child_chats = { value: 'ask' };
		const draft = customScriptDraft(
			{ rules: { read_chats: 'allow', run_child_chats: 'allow' } },
			ceiling,
		);
		expect(draft.read_chats).toBe('allow');
		expect(draft.run_child_chats).toBe('allow');
		expect(draft.send_message).toBe('deny');
		expect(effectiveScriptValue('read_chats', draft.read_chats, ceiling)).toBe('deny');
		expect(effectiveScriptValue('run_child_chats', draft.run_child_chats, ceiling)).toBe('ask');
		expect(customScriptSelection(draft, ceiling)).toEqual({
			rules: { ...scriptPreset('off'), run_child_chats: 'ask' },
		});
	});

	it('starts Custom drafts from preset values, current executor limits or Deny', () => {
		const ceiling = policy('allow');
		const unrestricted = Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, 'allow']));
		expect(customScriptDraft('executor', ceiling)).toEqual(unrestricted);
		ceiling.rules.read_chats = { value: 'ask' };
		ceiling.rules.send_message = { value: 'ask' };
		expect(customScriptDraft('executor', ceiling)).toEqual({
			...unrestricted,
			read_chats: 'ask',
			send_message: 'ask',
		});
		expect(customScriptDraft('standard', ceiling)).toEqual(scriptPreset('standard'));
		expect(customScriptDraft('off', ceiling)).toEqual(scriptPreset('off'));
		expect(customScriptDraft({ rules: { read_chats: 'deny' } }, ceiling)).toEqual({
			...scriptPreset('off'),
		});
	});

	it('labels stored presets by their choice and Custom rules as Custom', () => {
		expect(chatScriptPickerChoice('executor')).toBe('executor');
		expect(chatScriptPickerChoice('off')).toBe('off');
		expect(chatScriptPickerChoice('read-only')).toBe('read-only');
		expect(chatScriptPickerChoice('standard')).toBe('standard');
		expect(chatScriptPickerChoice('privileged')).toBe('privileged');
		expect(chatScriptPickerChoice({ rules: scriptPreset('standard') })).toBe('custom');
		expect(chatScriptPickerChoice({ rules: {} })).toBe('custom');
	});

	it('compares choices and opening ceilings by rule meaning rather than object identity', () => {
		const ceiling = policy('allow');
		const refreshed = policy('allow');
		expect(sameEffectiveScriptPolicy(ceiling, refreshed)).toBe(true);
		refreshed.rules.read_chats = { value: 'ask' };
		expect(sameEffectiveScriptPolicy(ceiling, refreshed)).toBe(false);
		expect(
			sameEffectiveScriptPolicy(
				scriptPolicyFixture('allow'),
				scriptPolicyFixture('allow', { enabled: false }),
			),
		).toBe(false);
		expect(sameEffectiveScriptPolicy(ceiling, undefined)).toBe(false);
		expect(
			sameChatScriptPermissions(
				{ rules: { read_chats: 'deny' } },
				{ rules: { read_chats: 'deny' } },
			),
		).toBe(true);
		expect(sameChatScriptPermissions({ rules: {} }, { rules: scriptPreset('off') })).toBe(true);
		expect(sameChatScriptPermissions('off', { rules: {} })).toBe(false);
		expect(sameChatScriptPermissions('standard', { rules: scriptPreset('standard') })).toBe(false);
		expect(sameChatScriptPermissions('read-only', 'read-only')).toBe(true);
	});

	it('orders Deny below Ask below Allow', () => {
		expect(narrowScriptValue('allow', 'ask')).toBe('ask');
		expect(narrowScriptValue('ask', 'deny')).toBe('deny');
		expect(narrowScriptValue('deny', 'allow')).toBe('deny');
		expect(narrowScriptValue('ask', 'allow')).toBe('ask');
	});
});
