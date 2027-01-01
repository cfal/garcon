import type { NativeHost } from './server-chooser';

export const NATIVE_KEYBOARD_EVENT = 'garcon-native-key';

export type NativeKeyboardEnvironment = Readonly<{ hardwareConnected: boolean; softwareHeight: number }>;
export type NativePointerRect = Readonly<{ x: number; y: number; width: number; height: number }>;
export interface NativeAppearance {
	setBackgroundColor?(hex: string): void;
}

export interface NativeKeyboard {
	environment?(): NativeKeyboardEnvironment;
	subscribeEnvironment?(listener: (env: NativeKeyboardEnvironment) => void): () => void;
	setPointerPolicy?(rects: readonly NativePointerRect[] | null): void;
	suppressContextMenu?(durationMs?: number): void;
	setSteerShortcutActive(active: boolean): void;
	paste?(): void;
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
	return keyboard;
}

export function getNativeKeyboard(target?: Window): NativeKeyboard | null {
	if (target) return keyboardFor(target);
	if (typeof window === 'undefined') return null;
	return keyboardFor(window);
}

export function setNativeSteerShortcutActive(active: boolean): void {
	getNativeKeyboard()?.setSteerShortcutActive(active);
}

export function requestNativePaste(target?: Window): boolean {
	const keyboard = getNativeKeyboard(target);
	if (typeof keyboard?.paste !== 'function') return false;
	keyboard.paste();
	return true;
}

function nativeHost(target?: Window): NativeHost | null {
	const host = (target ?? (typeof window === 'undefined' ? undefined : window))?.__GARCON_NATIVE__;
	return host?.version === 1 ? host : null;
}

function isAndroidNativeHost(host: NativeHost): boolean {
	return !host.keyboard && !host.titlebar;
}

export function canPasteByShortcut(target?: Window): boolean {
	const host = nativeHost(target);
	if (host?.keyboard && typeof host.keyboard.paste === 'function') return true;
	if (host && isAndroidNativeHost(host)) return false;
	return typeof navigator !== 'undefined' && typeof navigator.clipboard?.readText === 'function';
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

export function hasNativeKeyboardHost(target?: Window): boolean {
	return getNativeKeyboard(target) !== null;
}

export function getNativeKeyboardEnvironment(target?: Window): NativeKeyboardEnvironment | null {
	return getNativeKeyboard(target)?.environment?.() ?? null;
}

export function subscribeNativeKeyboardEnvironment(
	target: Window,
	listener: (env: NativeKeyboardEnvironment) => void,
): () => void {
	return keyboardFor(target)?.subscribeEnvironment?.(listener) ?? (() => {});
}

export function setNativePointerPolicy(rects: readonly NativePointerRect[] | null, target?: Window): void {
	getNativeKeyboard(target)?.setPointerPolicy?.(rects);
}

export function suppressNativeContextMenu(durationMs?: number, target?: Window): void {
	getNativeKeyboard(target)?.suppressContextMenu?.(durationMs);
}

export function setNativeBackgroundColor(hex: string, target?: Window): void {
	nativeHost(target)?.appearance?.setBackgroundColor?.(hex);
}
