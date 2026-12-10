interface EnterSubmissionParams {
	sendByShiftEnter: boolean;
	shiftKey: boolean;
	ctrlKey: boolean;
	metaKey: boolean;
	isComposing: boolean;
	isMobile?: boolean;
}

interface ComposerEnterActionParams extends EnterSubmissionParams {
	steerWithCtrlEnter: boolean;
	altKey: boolean;
}

interface ComposerEnterPreferences {
	sendByShiftEnter: boolean;
	steerWithCtrlEnter: boolean;
	isMobile?: boolean;
}

export type ComposerEnterAction = 'submit' | 'steer-preferred' | 'newline';

export function shouldSubmitOnEnter(params: EnterSubmissionParams): boolean {
	if (params.isMobile) return false;
	if (params.isComposing) return false;
	if (params.ctrlKey || params.metaKey) return false;
	return params.sendByShiftEnter ? params.shiftKey : !params.shiftKey;
}

export function resolveComposerEnterAction(params: ComposerEnterActionParams): ComposerEnterAction {
	if (params.isMobile || params.isComposing) return 'newline';
	if (
		params.steerWithCtrlEnter &&
		params.ctrlKey &&
		!params.metaKey &&
		!params.altKey &&
		!params.shiftKey
	)
		return 'steer-preferred';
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

export function canSubmitComposer(
	isDisabled: boolean,
	inputText: string,
	imageCount: number,
): boolean {
	if (isDisabled) return false;
	return inputText.trim().length > 0 || imageCount > 0;
}
