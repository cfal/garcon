import { afterEach, describe, expect, it, vi } from 'vitest';
import {
	NATIVE_KEYBOARD_EVENT,
	getNativeKeyboardEnvironment, hasNativeKeyboardHost, setNativeBackgroundColor,
	setNativePointerPolicy, subscribeNativeKeyboardEnvironment, suppressNativeContextMenu,
	getNativeKeyboard,
	nativeComposerInputContains,
	nativeSteerOrSubmitAllowed,
	setNativeSteerShortcutActive,
	subscribeNativeKeyboard,
	requestNativePaste,
	canPasteByShortcut,
	type NativeSteerAdmission,
} from '../native-keyboard';
import type { NativeHost } from '../server-chooser';

const ready: NativeSteerAdmission = {
	presented: true,
	focused: true,
	composing: false,
	readOnly: false,
	completionMenuOpen: false,
	steerWithCtrlEnter: true,
};

afterEach(() => {
	delete window.__GARCON_NATIVE__;
});

it('guards optional methods and forwards native environment, geometry, menu and theme calls', () => {
	const listener = vi.fn();
	expect(hasNativeKeyboardHost()).toBe(false);
	expect(getNativeKeyboardEnvironment()).toBeNull();
	subscribeNativeKeyboardEnvironment(window, listener)();
	const env = { hardwareConnected: true, softwareHeight: 0 };
	const dispose = vi.fn();
	const keyboard = {
		setSteerShortcutActive: vi.fn(), environment: () => env,
		subscribeEnvironment: vi.fn(() => dispose), setPointerPolicy: vi.fn(), suppressContextMenu: vi.fn(),
	};
	const appearance = { setBackgroundColor: vi.fn() };
	window.__GARCON_NATIVE__ = { version: 1, keyboard, appearance, requestServerChooser() {} };
	expect(hasNativeKeyboardHost(window)).toBe(true);
	expect(getNativeKeyboardEnvironment(window)).toEqual(env);
	subscribeNativeKeyboardEnvironment(window, listener)();
	expect(keyboard.subscribeEnvironment).toHaveBeenCalledWith(listener);
	expect(dispose).toHaveBeenCalledOnce();
	setNativePointerPolicy([]);
	setNativePointerPolicy(null);
	suppressNativeContextMenu(300);
	setNativeBackgroundColor('#ffffff');
	expect(keyboard.setPointerPolicy).toHaveBeenCalledWith([]);
	expect(keyboard.setPointerPolicy).toHaveBeenLastCalledWith(null);
	expect(keyboard.suppressContextMenu).toHaveBeenCalledWith(300);
	expect(appearance.setBackgroundColor).toHaveBeenCalledWith('#ffffff');
});

describe('native keyboard steering admission', () => {
	it('accepts only an editable focused composer with steering enabled', () => {
		expect(nativeSteerOrSubmitAllowed(ready)).toBe(true);
	});

	it.each([
		{ presented: false },
		{ focused: false },
		{ composing: true },
		{ readOnly: true },
		{ completionMenuOpen: true },
		{ steerWithCtrlEnter: false },
	])('rejects a blocked native action: %o', (blocked) => {
		expect(nativeSteerOrSubmitAllowed({ ...ready, ...blocked })).toBe(false);
	});

	it('targets only the active plain or formatted composer input', () => {
		const textarea = document.createElement('textarea');
		const formatted = document.createElement('div');
		const formattedChild = document.createElement('span');
		formatted.className = 'ProseMirror';
		formatted.contentEditable = 'true';
		formatted.append(formattedChild);
		expect(nativeComposerInputContains(textarea, textarea)).toBe(true);
		expect(nativeComposerInputContains(formatted, formattedChild)).toBe(true);
		expect(nativeComposerInputContains(formatted, textarea)).toBe(false);
		expect(nativeComposerInputContains(undefined, formatted)).toBe(false);
	});
});

describe('native keyboard capability', () => {
	const originalClipboard = Object.getOwnPropertyDescriptor(window.navigator, 'clipboard');

	function stubClipboard(readText?: () => Promise<string>): void {
		Object.defineProperty(window.navigator, 'clipboard', {
			value: readText ? { readText } : undefined,
			configurable: true,
		});
	}

	function installHost(host: Partial<NativeHost>): void {
		window.__GARCON_NATIVE__ = { version: 1, requestServerChooser() {}, ...host };
	}

	afterEach(() => {
		if (originalClipboard) Object.defineProperty(window.navigator, 'clipboard', originalClipboard);
		else Reflect.deleteProperty(window.navigator, 'clipboard');
	});

	it('requests a native paste only from a host that provides it', () => {
		const paste = vi.fn();
		const keyboard = { setSteerShortcutActive: vi.fn() };
		installHost({ keyboard });
		expect(requestNativePaste()).toBe(false);
		installHost({ keyboard: { ...keyboard, paste } });
		expect(requestNativePaste(window)).toBe(true);
		expect(paste).toHaveBeenCalledOnce();
		expect(requestNativePaste({} as Window)).toBe(false);
	});

	it('pastes by shortcut through the clipboard API in an ordinary browser', () => {
		stubClipboard();
		expect(canPasteByShortcut()).toBe(false);
		stubClipboard(async () => 'text');
		expect(canPasteByShortcut()).toBe(true);
	});

	it('pastes by shortcut in the iPad app without the clipboard API', () => {
		stubClipboard();
		const keyboard = { setSteerShortcutActive: vi.fn() };
		installHost({ keyboard });
		expect(canPasteByShortcut()).toBe(false);
		installHost({ keyboard: { ...keyboard, paste: vi.fn() } });
		expect(canPasteByShortcut()).toBe(true);
		stubClipboard(async () => 'text');
		expect(canPasteByShortcut()).toBe(true);
	});

	it('does not paste by shortcut in the Android app', () => {
		stubClipboard(async () => 'text');
		installHost({ appearance: {} });
		expect(canPasteByShortcut()).toBe(false);
		installHost({ titlebar: { requestHidden: vi.fn(), subscribe: vi.fn() } });
		expect(canPasteByShortcut()).toBe(true);
	});

	it('ignores synthetic native-key events in ordinary browsers', () => {
		const steer = vi.fn();
		subscribeNativeKeyboard(window, steer);
		window.dispatchEvent(new CustomEvent(NATIVE_KEYBOARD_EVENT, {
			detail: { action: 'steer-or-submit' },
		}));
		expect(steer).not.toHaveBeenCalled();
		expect(getNativeKeyboard()).toBeNull();
		setNativeSteerShortcutActive(true);
	});

	it('subscribes and publishes only through the validated host capability', () => {
		const steer = vi.fn();
		const keyboard = {
			setSteerShortcutActive(active: boolean) {
				expect(this).toBe(keyboard);
				steer(active);
			},
		};
		window.__GARCON_NATIVE__ = { version: 1, requestServerChooser() {}, keyboard };
		const unsubscribe = subscribeNativeKeyboard(window, () => steer('event'));
		for (const event of [
			new Event(NATIVE_KEYBOARD_EVENT),
			new CustomEvent(NATIVE_KEYBOARD_EVENT, { detail: null }),
			new CustomEvent(NATIVE_KEYBOARD_EVENT, { detail: { action: 'reload' } }),
		]) {
			window.dispatchEvent(event);
		}
		setNativeSteerShortcutActive(true);
		window.dispatchEvent(new CustomEvent(NATIVE_KEYBOARD_EVENT, {
			detail: { action: 'steer-or-submit' },
		}));
		setNativeSteerShortcutActive(false);
		expect(steer.mock.calls).toEqual([[true], ['event'], [false]]);
		unsubscribe();
		window.dispatchEvent(new CustomEvent(NATIVE_KEYBOARD_EVENT, {
			detail: { action: 'steer-or-submit' },
		}));
		expect(steer).toHaveBeenCalledTimes(3);
	});
});
