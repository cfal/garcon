import { afterEach, describe, expect, it } from 'vitest';
import { CommitExitGuard } from '../commit-exit-guard';

const guards: CommitExitGuard[] = [];

afterEach(() => {
	for (const guard of guards.splice(0)) guard.dispose();
});

function dispatchBeforeUnload(): boolean {
	const event = new Event('beforeunload', { cancelable: true });
	window.dispatchEvent(event);
	return event.defaultPrevented;
}

describe('CommitExitGuard', () => {
	it('guards retained drafts and releases on dispose', () => {
		let retainedDrafts = 0;
		const guard = new CommitExitGuard(() => retainedDrafts);
		guards.push(guard);
		guard.activate();

		expect(dispatchBeforeUnload()).toBe(false);
		retainedDrafts = 1;
		expect(dispatchBeforeUnload()).toBe(true);
		guard.dispose();
		expect(dispatchBeforeUnload()).toBe(false);
	});
});
