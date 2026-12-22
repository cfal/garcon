import { describe, expect, it } from 'vitest';
import {
	SCRIPT_PERMISSION_KEYS,
	scriptPreset,
	type EffectiveScriptPolicy,
	type ScriptPermissionValue,
	type ScriptRules,
} from '$shared/script-permissions';
import {
	chatScriptPickerChoice,
	chatScriptPresetSelection,
	customScriptDraft,
	customScriptSelection,
	effectiveScriptValue,
	narrowScriptValue,
	sameChatScriptPermissions,
	sameEffectiveScriptPolicy,
} from '../chat-script-picker';

function policy(value: ScriptPermissionValue): EffectiveScriptPolicy {
	return Object.fromEntries(
		SCRIPT_PERMISSION_KEYS.map((key) => [key, { value }]),
	) as EffectiveScriptPolicy;
}

describe('chat script picker model', () => {
	it('builds every non-Off preset with scriptPreset when limits are available', () => {
		const ceiling = policy('allow');
		for (const preset of ['read-only', 'standard', 'privileged'] as const) {
			expect(chatScriptPresetSelection(preset, ceiling)).toEqual({
				mode: 'custom',
				rules: scriptPreset(preset),
			});
			expect(chatScriptPresetSelection(preset)).toBeNull();
		}
		expect(chatScriptPresetSelection('off')).toEqual({ mode: 'off' });
	});

	it('narrows presets to Deny and Ask ceilings', () => {
		const ceiling = policy('allow');
		ceiling.read_chat = { value: 'deny' };
		ceiling.start_chat = { value: 'ask' };
		ceiling.chat_id = { value: 'deny', constraint: 'turn-profile' };
		const selection = chatScriptPresetSelection('privileged', ceiling);
		expect(selection).toMatchObject({
			mode: 'custom',
			rules: {
				read_chat: 'deny',
				start_chat: 'ask',
				chat_id: 'deny',
				send_message: 'allow',
			},
		});
	});

	it('keeps selected and effective values distinct until Custom is applied', () => {
		const ceiling = policy('deny');
		ceiling.start_chat = { value: 'ask' };
		const draft = customScriptDraft({ mode: 'custom', rules: { read_chat: 'allow' } }, ceiling);
		expect(draft.read_chat).toBe('allow');
		expect(draft.start_chat).toBe('allow');
		expect(draft.send_message).toBe('allow');
		expect(effectiveScriptValue('read_chat', draft.read_chat, ceiling)).toBe('deny');
		expect(effectiveScriptValue('start_chat', draft.start_chat, ceiling)).toBe('ask');
		const expected = Object.fromEntries(
			SCRIPT_PERMISSION_KEYS.map((key) => [key, key === 'start_chat' ? 'ask' : 'deny']),
		) as ScriptRules;
		expect(customScriptSelection(draft, ceiling)).toEqual({ mode: 'custom', rules: expected });
	});

	it('starts executor Custom drafts at the current ceiling and Off drafts at Deny', () => {
		const ceiling = policy('allow');
		ceiling.read_chat = { value: 'ask' };
		ceiling.start_chat = { value: 'ask' };
		expect(customScriptDraft({ mode: 'executor' }, ceiling)).toEqual(
			Object.fromEntries(
				SCRIPT_PERMISSION_KEYS.map((key) => [
					key,
					key === 'read_chat' || key === 'start_chat' ? 'ask' : 'allow',
				]),
			),
		);
		expect(customScriptDraft({ mode: 'off' }, ceiling)).toEqual(scriptPreset('off'));
	});

	it('recognizes a preset after ceiling narrowing without hiding a sparse Custom choice', () => {
		const ceiling = policy('allow');
		ceiling.read_chat = { value: 'deny' };
		const narrowed = chatScriptPresetSelection('standard', ceiling);
		expect(narrowed).not.toBeNull();
		if (!narrowed) return;
		expect(chatScriptPickerChoice(narrowed, ceiling)).toBe('standard');
		expect(chatScriptPickerChoice({ mode: 'custom', rules: { read_chat: 'deny' } }, ceiling)).toBe(
			'custom',
		);
		expect(chatScriptPickerChoice({ mode: 'executor' }, ceiling)).toBe('executor');
		expect(chatScriptPickerChoice({ mode: 'off' }, ceiling)).toBe('off');
	});

	it('labels every complete all-deny Custom choice as Off', () => {
		const ceiling = policy('deny');
		const narrowed = chatScriptPresetSelection('read-only', ceiling);
		expect(narrowed).toEqual({ mode: 'custom', rules: scriptPreset('off') });
		if (!narrowed) return;
		expect(chatScriptPickerChoice(narrowed, ceiling)).toBe('off');
		expect(chatScriptPickerChoice({ mode: 'custom', rules: scriptPreset('off') }, ceiling)).toBe(
			'off',
		);
	});

	it('compares opening authority by rule meaning rather than object identity', () => {
		const ceiling = policy('allow');
		const refreshed = policy('allow');
		refreshed.read_chat = { value: 'ask' };
		expect(sameEffectiveScriptPolicy(ceiling, policy('allow'))).toBe(true);
		expect(sameEffectiveScriptPolicy(ceiling, refreshed)).toBe(false);
		expect(sameEffectiveScriptPolicy(ceiling, undefined)).toBe(false);
		expect(
			sameChatScriptPermissions(
				{ mode: 'custom' },
				{ mode: 'custom', rules: scriptPreset('privileged') },
			),
		).toBe(true);
		expect(
			sameChatScriptPermissions(
				{ mode: 'custom' },
				{ mode: 'custom', rules: { read_chat: 'deny' } },
			),
		).toBe(false);
	});

	it('orders Deny below Ask below Allow', () => {
		expect(narrowScriptValue('allow', 'ask')).toBe('ask');
		expect(narrowScriptValue('ask', 'deny')).toBe('deny');
		expect(narrowScriptValue('deny', 'allow')).toBe('deny');
		expect(narrowScriptValue('ask', 'allow')).toBe('ask');
	});
});
