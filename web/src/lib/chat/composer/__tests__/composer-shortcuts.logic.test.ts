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

	it('submits on Enter when sendByShiftEnter is disabled', () => {
		expect(submitOnEnter({ sendByShiftEnter: false })).toBe(true);
	});

	it('does not submit on Shift+Enter when sendByShiftEnter is disabled', () => {
		expect(submitOnEnter({ sendByShiftEnter: false, shiftKey: true })).toBe(false);
	});

	it('submits on Shift+Enter when sendByShiftEnter is enabled', () => {
		expect(submitOnEnter({ sendByShiftEnter: true, shiftKey: true })).toBe(true);
	});

	it('does not submit on Enter when sendByShiftEnter is enabled', () => {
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

	it('ignores the mobile Shift+Enter preference in desktop layout', () => {
		expect(
			submitOnEnter({
				isMobile: false,
				sendByShiftEnter: false,
				mobileSendByShiftEnter: true,
				shiftKey: false,
			}),
		).toBe(true);
		expect(
			submitOnEnter({
				isMobile: false,
				sendByShiftEnter: true,
				mobileSendByShiftEnter: false,
				shiftKey: true,
			}),
		).toBe(true);
	});

	it('defaults mobile layout to Shift+Enter sending with hardware keyboard and Enter newline', () => {
		expect(submitOnEnter({ isMobile: true, sendByShiftEnter: false })).toBe(false);
		expect(submitOnEnter({ isMobile: true, sendByShiftEnter: false, shiftKey: true })).toBe(true);
		expect(
			submitOnEnter({
				isMobile: true,
				sendByShiftEnter: false,
				mobileSendByShiftEnter: true,
				shiftKey: true,
			}),
		).toBe(true);
	});

	it('uses mobileSendByShiftEnter rather than sendByShiftEnter in mobile layout', () => {
		expect(
			submitOnEnter({
				isMobile: true,
				sendByShiftEnter: true,
				mobileSendByShiftEnter: false,
				shiftKey: false,
			}),
		).toBe(true);
		expect(
			submitOnEnter({
				isMobile: true,
				sendByShiftEnter: true,
				mobileSendByShiftEnter: false,
				shiftKey: true,
			}),
		).toBe(false);
		expect(
			submitOnEnter({
				isMobile: true,
				sendByShiftEnter: false,
				mobileSendByShiftEnter: true,
				shiftKey: false,
			}),
		).toBe(false);
	});

	it('guards auto-capitalized Shift+Enter while the mobile software keyboard is visible', () => {
		expect(
			submitOnEnter({
				isMobile: true,
				mobileSendByShiftEnter: true,
				shiftKey: true,
				softKeyboardVisible: true,
			}),
		).toBe(false);
		expect(
			submitOnEnter({
				isMobile: true,
				mobileSendByShiftEnter: false,
				shiftKey: false,
				softKeyboardVisible: true,
			}),
		).toBe(true);
		expect(
			submitOnEnter({
				isMobile: false,
				sendByShiftEnter: true,
				shiftKey: true,
				softKeyboardVisible: true,
			}),
		).toBe(true);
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

	it('supports Ctrl+Enter and Cmd+Enter steering in mobile layout', () => {
		expect(resolve({ isMobile: true, ctrlKey: true })).toBe('steer-preferred');
		expect(resolve({ isMobile: true, metaKey: true })).toBe('steer-preferred');
		expect(resolve({ isMobile: true, ctrlKey: true, isComposing: true })).toBe('newline');
		expect(resolve({ metaKey: true, isComposing: true })).toBe('newline');
	});

	it('submits Cmd+Enter and preserves Enter layout preferences in New Chat', () => {
		const newChat = { allowModEnterSubmit: true, steerWithCtrlEnter: false };
		expect(resolve({ ...newChat, metaKey: true })).toBe('submit');
		expect(resolve({ ...newChat, metaKey: true, isMobile: true })).toBe('submit');
		expect(resolve({ ...newChat, metaKey: true, steerWithCtrlEnter: true })).toBe('submit');
		expect(resolve({ ...newChat, ctrlKey: true })).toBe('newline');
		expect(resolve({ ...newChat, isMobile: true })).toBe('newline');
		expect(resolve({ ...newChat, isMobile: true, shiftKey: true })).toBe('submit');
		expect(resolve({ ...newChat, isMobile: true, shiftKey: true, softKeyboardVisible: true })).toBe(
			'newline',
		);
		expect(
			resolve({ ...newChat, isMobile: true, mobileSendByShiftEnter: false, shiftKey: false }),
		).toBe('submit');
	});
});

describe('resolveComposerKeydownAction', () => {
	it('forwards event modifiers and mobile keyboard visibility to the Enter matrix', () => {
		const preferences = {
			sendByShiftEnter: false,
			mobileSendByShiftEnter: true,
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
});
