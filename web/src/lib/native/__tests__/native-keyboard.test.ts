import { describe, expect, it, vi } from 'vitest';
import {
	NATIVE_KEYBOARD_EVENT,
	nativeSteerOrSubmitAllowed,
	subscribeNativeKeyboard,
	type NativeSteerAdmission,
} from '../native-keyboard';

const ready: NativeSteerAdmission = {
	presented: true,
	focused: true,
	composing: false,
	readOnly: false,
	completionMenuOpen: false,
	steerWithCtrlEnter: true,
};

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
});

describe('native keyboard event receiver', () => {
	it('handles only the fixed steering action and removes its listener', () => {
		const target = new EventTarget();
		const steer = vi.fn();
		const unsubscribe = subscribeNativeKeyboard(target, steer);
		for (const event of [
			new Event(NATIVE_KEYBOARD_EVENT),
			new CustomEvent(NATIVE_KEYBOARD_EVENT, { detail: null }),
			new CustomEvent(NATIVE_KEYBOARD_EVENT, { detail: { action: 'reload' } }),
			new CustomEvent('garcon-other-key', { detail: { action: 'steer-or-submit' } }),
		]) {
			target.dispatchEvent(event);
		}
		expect(steer).not.toHaveBeenCalled();
		target.dispatchEvent(
			new CustomEvent(NATIVE_KEYBOARD_EVENT, { detail: { action: 'steer-or-submit' } }),
		);
		expect(steer).toHaveBeenCalledOnce();
		unsubscribe();
		target.dispatchEvent(
			new CustomEvent(NATIVE_KEYBOARD_EVENT, { detail: { action: 'steer-or-submit' } }),
		);
		expect(steer).toHaveBeenCalledOnce();
	});
});
