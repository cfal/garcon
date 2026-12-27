import type { MobileSendKey } from './preference-definitions.js';

interface ComposerEnterPreferences {
	sendByShiftEnter: boolean;
	mobileSendKey?: MobileSendKey;
	steerWithCtrlEnter: boolean;
	isMobile?: boolean;
	softKeyboardVisible?: boolean;
}

interface ComposerEnterEvent {
	shiftKey: boolean;
	ctrlKey: boolean;
	metaKey: boolean;
	altKey: boolean;
	isComposing: boolean;
}

type EnterSubmissionParams = Omit<ComposerEnterEvent, 'altKey'> &
	Pick<
		ComposerEnterPreferences,
		'sendByShiftEnter' | 'mobileSendKey' | 'isMobile' | 'softKeyboardVisible'
	>;

type ComposerEnterActionParams = ComposerEnterPreferences & ComposerEnterEvent;

export type ComposerEnterAction = 'submit' | 'steer-preferred' | 'newline';

export function shouldSubmitOnEnter(params: EnterSubmissionParams): boolean {
	if (params.isComposing || params.ctrlKey || params.metaKey) return false;
	if (params.isMobile) {
		const mode = params.mobileSendKey ?? 'none';
		if (mode === 'none') return false;
		if (mode === 'enter') return !params.shiftKey;
		return params.shiftKey && !params.softKeyboardVisible;
	}
	return params.sendByShiftEnter
		? params.shiftKey && !params.softKeyboardVisible
		: !params.shiftKey;
}

export function resolveComposerEnterAction(params: ComposerEnterActionParams): ComposerEnterAction {
	if (params.isComposing) return 'newline';
	const exactModEnter = params.ctrlKey !== params.metaKey && !params.altKey && !params.shiftKey;
	if (exactModEnter && params.steerWithCtrlEnter) return 'steer-preferred';
	if (exactModEnter && params.metaKey) return 'submit';
	return shouldSubmitOnEnter(params) ? 'submit' : 'newline';
}

export function resolveComposerKeydownAction(
	event: ComposerEnterEvent,
	preferences: ComposerEnterPreferences,
): ComposerEnterAction {
	return resolveComposerEnterAction({
		...preferences,
		shiftKey: event.shiftKey,
		ctrlKey: event.ctrlKey,
		metaKey: event.metaKey,
		altKey: event.altKey,
		isComposing: event.isComposing,
	});
}
