interface EnterSubmissionParams {
	sendByShiftEnter: boolean;
	mobileSendByShiftEnter?: boolean;
	shiftKey: boolean;
	ctrlKey: boolean;
	metaKey: boolean;
	isComposing: boolean;
	isMobile?: boolean;
	softKeyboardVisible?: boolean;
}

interface ComposerEnterActionParams extends EnterSubmissionParams {
	steerWithCtrlEnter: boolean;
	altKey: boolean;
	allowModEnterSubmit?: boolean;
}

interface ComposerEnterPreferences {
	sendByShiftEnter: boolean;
	mobileSendByShiftEnter?: boolean;
	steerWithCtrlEnter: boolean;
	isMobile?: boolean;
	softKeyboardVisible?: boolean;
	allowModEnterSubmit?: boolean;
}

export type ComposerEnterAction = 'submit' | 'steer-preferred' | 'newline';

export function shouldSubmitOnEnter(params: EnterSubmissionParams): boolean {
	if (params.isComposing) return false;
	if (params.ctrlKey || params.metaKey) return false;
	const effectiveSendByShiftEnter = params.isMobile
		? (params.mobileSendByShiftEnter ?? true)
		: params.sendByShiftEnter;
	if (params.isMobile && effectiveSendByShiftEnter && params.softKeyboardVisible) return false;
	return effectiveSendByShiftEnter ? params.shiftKey : !params.shiftKey;
}

export function resolveComposerEnterAction(params: ComposerEnterActionParams): ComposerEnterAction {
	if (params.isComposing) return 'newline';
	const exactCtrlEnter = params.ctrlKey && !params.metaKey && !params.altKey && !params.shiftKey;
	const exactCmdEnter = params.metaKey && !params.ctrlKey && !params.altKey && !params.shiftKey;
	if (!params.allowModEnterSubmit && params.steerWithCtrlEnter && (exactCtrlEnter || exactCmdEnter))
		return 'steer-preferred';
	if (exactCmdEnter && (params.allowModEnterSubmit || !params.steerWithCtrlEnter)) return 'submit';
	return shouldSubmitOnEnter(params) ? 'submit' : 'newline';
}

export function resolveComposerKeydownAction(
	event: Pick<KeyboardEvent, 'shiftKey' | 'ctrlKey' | 'metaKey' | 'altKey' | 'isComposing'>,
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
