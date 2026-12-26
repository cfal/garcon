export const NATIVE_KEYBOARD_EVENT = 'garcon-native-key';

export interface NativeSteerAdmission {
	presented: boolean;
	focused: boolean;
	composing: boolean;
	readOnly: boolean;
	completionMenuOpen: boolean;
	steerWithCtrlEnter: boolean;
}

export function nativeSteerOrSubmitAllowed(admission: NativeSteerAdmission): boolean {
	return (
		admission.presented &&
		admission.focused &&
		!admission.composing &&
		!admission.readOnly &&
		!admission.completionMenuOpen &&
		admission.steerWithCtrlEnter
	);
}

export function subscribeNativeKeyboard(
	target: EventTarget,
	onSteerOrSubmit: () => void,
): () => void {
	const listener = (event: Event) => {
		const detail: unknown = (event as CustomEvent<unknown>).detail;
		if (
			typeof detail !== 'object' ||
			detail === null ||
			!('action' in detail) ||
			detail.action !== 'steer-or-submit'
		)
			return;
		onSteerOrSubmit();
	};
	target.addEventListener(NATIVE_KEYBOARD_EVENT, listener);
	return () => target.removeEventListener(NATIVE_KEYBOARD_EVENT, listener);
}
