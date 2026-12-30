import { expect, it } from 'vitest';
import { attachExitGuard } from '../exit-guard';

function exitIsBlocked(): boolean {
	return !window.dispatchEvent(new Event('beforeunload', { cancelable: true }));
}

it('blocks exit only while work is unsaved and until released', () => {
	let unsaved = false;
	const release = attachExitGuard(() => unsaved);
	expect(exitIsBlocked()).toBe(false);
	unsaved = true;
	expect(exitIsBlocked()).toBe(true);
	release();
	expect(exitIsBlocked()).toBe(false);
});
