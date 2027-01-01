import type { NativeTitlebar } from './titlebar';
import type { NativeLifecycle } from './lifecycle';
import type { NativeAppearance, NativeKeyboard } from './native-keyboard';

export interface NativeServerChooser {
	requestServerChooser(): void;
	closeWindow?(): void;
}

export interface NativeHost extends NativeServerChooser {
	readonly version: 1;
	readonly titlebar?: NativeTitlebar;
	readonly lifecycle?: NativeLifecycle;
	readonly appearance?: NativeAppearance;
	readonly keyboard?: NativeKeyboard;
}

declare global {
	interface Window {
		__GARCON_NATIVE__?: NativeHost;
	}
}

export function getNativeServerChooser(): NativeServerChooser | null {
	if (typeof window === 'undefined') return null;
	const host = window.__GARCON_NATIVE__;
	if (host?.version !== 1 || typeof host.requestServerChooser !== 'function') return null;
	const chooser: NativeServerChooser = { requestServerChooser: () => host.requestServerChooser() };
	const closeWindow = host.closeWindow;
	if (typeof closeWindow === 'function') chooser.closeWindow = () => closeWindow.call(host);
	return chooser;
}
