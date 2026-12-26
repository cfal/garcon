export const NATIVE_KEYBOARD_EVENT = 'garcon-native-key';

export interface NativeKeyboard {
	setSteerShortcutActive(active: boolean): void;
}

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

export function nativeComposerInputContains(
	input: HTMLElement | undefined,
	target: EventTarget | null,
): input is HTMLElement {
	return (
		input !== undefined &&
		(input === target ||
			(typeof (target as Node | null)?.nodeType === 'number' && input.contains(target as Node)))
	);
}

function keyboardFor(target: Window): NativeKeyboard | null {
	const host = target.__GARCON_NATIVE__;
	const keyboard = host?.keyboard;
	if (host?.version !== 1 || typeof keyboard?.setSteerShortcutActive !== 'function') return null;
	return {
		setSteerShortcutActive: active => keyboard.setSteerShortcutActive(active),
	};
}

export function getNativeKeyboard(): NativeKeyboard | null {
	if (typeof window === 'undefined') return null;
	return keyboardFor(window);
}

export function setNativeSteerShortcutActive(active: boolean): void {
	getNativeKeyboard()?.setSteerShortcutActive(active);
}

export function subscribeNativeKeyboard(
	target: Window,
	onSteerOrSubmit: () => void,
): () => void {
	if (!keyboardFor(target)) return () => {};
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
