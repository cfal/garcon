import { describe, expect, it } from 'vitest';
import {
	shouldSubmitOnEnter,
	resolveComposerEnterAction,
	resolveComposerKeydownAction,
} from '$lib/chat/composer/composer-shortcuts.js';

const enterEvent = (
	overrides: Partial<Parameters<typeof resolveComposerKeydownAction>[0]> = {},
): Parameters<typeof resolveComposerKeydownAction>[0] => ({
	shiftKey: false,
	ctrlKey: false,
	metaKey: false,
	altKey: false,
	isComposing: false,
	...overrides,
});

type KeydownEvent = Parameters<typeof resolveComposerKeydownAction>[0];

function prototypeKeydownEvent(overrides: Partial<KeydownEvent> = {}): KeydownEvent {
	const values = enterEvent(overrides);
	const proto = {};
	for (const key of ['shiftKey', 'ctrlKey', 'metaKey', 'altKey', 'isComposing'] as const) {
		Object.defineProperty(proto, key, {
			get: () => values[key],
			enumerable: true,
		});
	}
	const event = Object.create(proto) as KeydownEvent;
	expect(Object.keys(event)).toEqual([]);
	return event;
}

describe('shouldSubmitOnEnter', () => {
	const submitOnEnter = (overrides: Partial<Parameters<typeof shouldSubmitOnEnter>[0]> = {}) =>
		shouldSubmitOnEnter({
			sendByShiftEnter: false,
			shiftKey: false,
			ctrlKey: false,
			metaKey: false,
			isComposing: false,
			...overrides,
		});

	it('submits on Enter when sendByShiftEnter is disabled in desktop layout', () => {
		expect(submitOnEnter({ sendByShiftEnter: false })).toBe(true);
	});

	it('does not submit on Shift+Enter when sendByShiftEnter is disabled in desktop layout', () => {
		expect(submitOnEnter({ sendByShiftEnter: false, shiftKey: true })).toBe(false);
	});

	it('submits on Shift+Enter when sendByShiftEnter is enabled in desktop layout', () => {
		expect(submitOnEnter({ sendByShiftEnter: true, shiftKey: true })).toBe(true);
	});

	it('does not submit on Enter when sendByShiftEnter is enabled in desktop layout', () => {
		expect(submitOnEnter({ sendByShiftEnter: true, shiftKey: false })).toBe(false);
	});

	it('never submits when Ctrl or Cmd is pressed', () => {
		expect(submitOnEnter({ sendByShiftEnter: false, ctrlKey: true })).toBe(false);
		expect(submitOnEnter({ sendByShiftEnter: true, shiftKey: true, metaKey: true })).toBe(false);
	});

	it('never submits while composing text', () => {
		expect(submitOnEnter({ isComposing: true })).toBe(false);
		expect(submitOnEnter({ isComposing: true, sendByShiftEnter: true, shiftKey: true })).toBe(
			false,
		);
	});

	it('ignores mobileSendKey in desktop layout', () => {
		expect(
			submitOnEnter({
				isMobile: false,
				sendByShiftEnter: false,
				mobileSendKey: 'shift-enter',
			}),
		).toBe(true);
		expect(
			submitOnEnter({
				isMobile: false,
				sendByShiftEnter: true,
				mobileSendKey: 'enter',
				shiftKey: true,
			}),
		).toBe(true);
	});

	it('defaults mobile layout to newline for both Enter and Shift+Enter (mobileSendKey none)', () => {
		expect(submitOnEnter({ isMobile: true, sendByShiftEnter: false })).toBe(false);
		expect(submitOnEnter({ isMobile: true, sendByShiftEnter: false, shiftKey: true })).toBe(false);
		expect(submitOnEnter({ isMobile: true, sendByShiftEnter: true, shiftKey: true })).toBe(false);
		expect(
			submitOnEnter({
				isMobile: true,
				mobileSendKey: 'none',
				shiftKey: true,
				softKeyboardVisible: false,
			}),
		).toBe(false);
	});

	it('uses Shift+Enter for sending on mobile when mobileSendKey is shift-enter', () => {
		const base = { isMobile: true, mobileSendKey: 'shift-enter' as const, sendByShiftEnter: false };
		expect(submitOnEnter({ ...base, shiftKey: false, softKeyboardVisible: false })).toBe(false);
		expect(submitOnEnter({ ...base, shiftKey: true, softKeyboardVisible: false })).toBe(true);
		expect(submitOnEnter({ ...base, shiftKey: false, softKeyboardVisible: true })).toBe(false);
		expect(submitOnEnter({ ...base, shiftKey: true, softKeyboardVisible: true })).toBe(false);
	});

	it('uses Enter for sending on mobile when mobileSendKey is enter', () => {
		const base = { isMobile: true, mobileSendKey: 'enter' as const, sendByShiftEnter: false };
		expect(submitOnEnter({ ...base, shiftKey: false, softKeyboardVisible: false })).toBe(true);
		expect(submitOnEnter({ ...base, shiftKey: true, softKeyboardVisible: false })).toBe(false);
		expect(submitOnEnter({ ...base, shiftKey: false, softKeyboardVisible: true })).toBe(true);
		expect(submitOnEnter({ ...base, shiftKey: true, softKeyboardVisible: true })).toBe(false);
	});

	it('guards auto-capitalized Shift+Enter with sendByShiftEnter on wide iPad desktop layout too', () => {
		const base = { isMobile: false, sendByShiftEnter: true, shiftKey: true };
		expect(submitOnEnter({ ...base, softKeyboardVisible: true })).toBe(false);
		expect(submitOnEnter({ ...base, softKeyboardVisible: false })).toBe(true);
		expect(
			submitOnEnter({
				isMobile: false,
				sendByShiftEnter: false,
				shiftKey: false,
				softKeyboardVisible: true,
			}),
		).toBe(true);
	});

	it('never submits on Enter while composing in any mobileSendKey mode', () => {
		for (const mobileSendKey of ['none', 'shift-enter', 'enter'] as const) {
			expect(
				submitOnEnter({
					isMobile: true,
					mobileSendKey,
					isComposing: true,
					shiftKey: false,
					softKeyboardVisible: false,
				}),
			).toBe(false);
			expect(
				submitOnEnter({
					isMobile: true,
					mobileSendKey,
					isComposing: true,
					shiftKey: true,
					softKeyboardVisible: false,
				}),
			).toBe(false);
		}
	});
});

describe('resolveComposerEnterAction', () => {
	const resolve = (overrides: Partial<Parameters<typeof resolveComposerEnterAction>[0]> = {}) =>
		resolveComposerEnterAction({
			sendByShiftEnter: false,
			steerWithCtrlEnter: true,
			shiftKey: false,
			ctrlKey: false,
			metaKey: false,
			altKey: false,
			isComposing: false,
			...overrides,
		});

	it('preserves the desktop Enter and Shift+Enter submission matrix', () => {
		expect(resolve()).toBe('submit');
		expect(resolve({ shiftKey: true })).toBe('newline');
		expect(resolve({ sendByShiftEnter: true })).toBe('newline');
		expect(resolve({ sendByShiftEnter: true, shiftKey: true })).toBe('submit');
	});

	it('prefers steering for exact Ctrl+Enter or Cmd+Enter when steering is enabled', () => {
		expect(resolve({ ctrlKey: true })).toBe('steer-preferred');
		expect(resolve({ metaKey: true })).toBe('steer-preferred');
		expect(resolve({ ctrlKey: true, shiftKey: true })).toBe('newline');
		expect(resolve({ ctrlKey: true, altKey: true })).toBe('newline');
		expect(resolve({ ctrlKey: true, metaKey: true })).toBe('newline');
		expect(resolve({ metaKey: true, shiftKey: true })).toBe('newline');
		expect(resolve({ metaKey: true, altKey: true })).toBe('newline');
	});

	it('keeps Ctrl+Enter on newline and routes Cmd+Enter to submit when steering is disabled', () => {
		expect(resolve({ ctrlKey: true, steerWithCtrlEnter: false })).toBe('newline');
		expect(resolve({ metaKey: true, steerWithCtrlEnter: false })).toBe('submit');
		expect(resolve({ metaKey: true, steerWithCtrlEnter: false, isMobile: true })).toBe('submit');
		expect(resolve({ ctrlKey: true, steerWithCtrlEnter: false, isMobile: true })).toBe('newline');
	});

	it('keeps Enter and Shift+Enter on newline with mobileSendKey none while mod chords send or steer', () => {
		const base = { isMobile: true, mobileSendKey: 'none' as const, softKeyboardVisible: false };
		expect(resolve({ ...base })).toBe('newline');
		expect(resolve({ ...base, shiftKey: true })).toBe('newline');
		expect(resolve({ ...base, metaKey: true })).toBe('steer-preferred');
		expect(resolve({ ...base, ctrlKey: true })).toBe('steer-preferred');
		expect(resolve({ ...base, metaKey: true, steerWithCtrlEnter: false })).toBe('submit');
	});

	it('applies shift-enter and enter mobileSendKey modes in mobile layout', () => {
		expect(resolve({ isMobile: true, mobileSendKey: 'shift-enter', shiftKey: true })).toBe(
			'submit',
		);
		expect(resolve({ isMobile: true, mobileSendKey: 'shift-enter', shiftKey: false })).toBe(
			'newline',
		);
		expect(resolve({ isMobile: true, mobileSendKey: 'enter', shiftKey: false })).toBe('submit');
		expect(resolve({ isMobile: true, mobileSendKey: 'enter', shiftKey: true })).toBe('newline');
	});

	it('guards auto-capitalized Shift+Enter on wide iPad desktop layout with sendByShiftEnter', () => {
		const wideIpad = { isMobile: false, sendByShiftEnter: true, softKeyboardVisible: true };
		expect(resolve({ ...wideIpad, shiftKey: true })).toBe('newline');
		expect(resolve({ ...wideIpad, shiftKey: false })).toBe('newline');
		expect(resolve({ ...wideIpad, shiftKey: true, softKeyboardVisible: false })).toBe('submit');
		expect(resolve({ ...wideIpad, shiftKey: false, ctrlKey: true })).toBe('steer-preferred');
	});

	it('preserves newlines during composition', () => {
		expect(resolve({ ctrlKey: true, isComposing: true })).toBe('newline');
		expect(resolve({ metaKey: true, isComposing: true })).toBe('newline');
	});

	it('submits Cmd+Enter and respects mobileSendKey in New Chat', () => {
		const newChat = { steerWithCtrlEnter: false };
		expect(resolve({ ...newChat, metaKey: true })).toBe('submit');
		expect(resolve({ ...newChat, metaKey: true, isMobile: true })).toBe('submit');
		expect(resolve({ ...newChat, metaKey: true, isMobile: true, mobileSendKey: 'none' })).toBe(
			'submit',
		);
		expect(resolve({ ...newChat, ctrlKey: true })).toBe('newline');
		expect(resolve({ ...newChat, isMobile: true, mobileSendKey: 'none' })).toBe('newline');
		expect(resolve({ ...newChat, isMobile: true, mobileSendKey: 'none', shiftKey: true })).toBe(
			'newline',
		);
		expect(resolve({ ...newChat, isMobile: true, mobileSendKey: 'enter', shiftKey: false })).toBe(
			'submit',
		);
		expect(
			resolve({ ...newChat, isMobile: true, mobileSendKey: 'shift-enter', shiftKey: true }),
		).toBe('submit');
		expect(
			resolve({
				...newChat,
				isMobile: true,
				mobileSendKey: 'shift-enter',
				shiftKey: true,
				softKeyboardVisible: true,
			}),
		).toBe('newline');
	});
});

describe('resolveComposerKeydownAction', () => {
	it('forwards event modifiers and mobile send preferences to the Enter matrix', () => {
		const preferences = {
			sendByShiftEnter: false,
			mobileSendKey: 'shift-enter' as const,
			steerWithCtrlEnter: true,
			isMobile: true,
		};
		expect(resolveComposerKeydownAction(enterEvent(), preferences)).toBe('newline');
		expect(resolveComposerKeydownAction(enterEvent({ shiftKey: true }), preferences)).toBe(
			'submit',
		);
		expect(
			resolveComposerKeydownAction(enterEvent({ shiftKey: true }), {
				...preferences,
				softKeyboardVisible: true,
			}),
		).toBe('newline');
		expect(resolveComposerKeydownAction(enterEvent({ metaKey: true }), preferences)).toBe(
			'steer-preferred',
		);
		expect(
			resolveComposerKeydownAction(enterEvent({ metaKey: true, isComposing: true }), preferences),
		).toBe('newline');
	});

	it('reads modifiers from KeyboardEvent-style prototype getters', () => {
		const shiftEnter = prototypeKeydownEvent({ shiftKey: true });
		expect(Object.keys(shiftEnter)).toEqual([]);
		expect(
			resolveComposerKeydownAction(shiftEnter, {
				sendByShiftEnter: false,
				steerWithCtrlEnter: true,
			}),
		).toBe('newline');
		expect(
			resolveComposerKeydownAction(shiftEnter, {
				sendByShiftEnter: true,
				steerWithCtrlEnter: true,
			}),
		).toBe('submit');
		expect(
			resolveComposerKeydownAction(prototypeKeydownEvent({ ctrlKey: true }), {
				sendByShiftEnter: false,
				steerWithCtrlEnter: true,
			}),
		).toBe('steer-preferred');
		expect(
			resolveComposerKeydownAction(prototypeKeydownEvent({ metaKey: true }), {
				sendByShiftEnter: false,
				steerWithCtrlEnter: true,
			}),
		).toBe('steer-preferred');
		expect(
			resolveComposerKeydownAction(prototypeKeydownEvent({ metaKey: true }), {
				sendByShiftEnter: false,
				steerWithCtrlEnter: false,
			}),
		).toBe('submit');
		expect(
			resolveComposerKeydownAction(shiftEnter, {
				sendByShiftEnter: false,
				steerWithCtrlEnter: true,
				isMobile: true,
				mobileSendKey: 'shift-enter',
				softKeyboardVisible: false,
			}),
		).toBe('submit');
		expect(
			resolveComposerKeydownAction(prototypeKeydownEvent({ shiftKey: true, isComposing: true }), {
				sendByShiftEnter: true,
				steerWithCtrlEnter: true,
			}),
		).toBe('newline');
	});
});
