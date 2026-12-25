import { describe, expect, it } from 'vitest';
import { LatestOperation } from '../latest-operation';

describe('LatestOperation', () => {
	it('invalidates and aborts the previous handle before notifying listeners', () => {
		const operation = new LatestOperation();
		const first = operation.begin();
		expect(first.isCurrent()).toBe(true);
		let currentAtAbort: boolean | undefined;
		first.signal.addEventListener('abort', () => {
			currentAtAbort = first.isCurrent();
		});
		const second = operation.begin();
		expect(currentAtAbort).toBe(false);
		expect(first.signal.aborted).toBe(true);
		expect(first.isCurrent()).toBe(false);
		expect(second.signal.aborted).toBe(false);
		expect(second.isCurrent()).toBe(true);
	});

	it('allows another run after cancellation', () => {
		const operation = new LatestOperation();
		const first = operation.begin();
		operation.cancel();
		expect(first.signal.aborted).toBe(true);
		expect(first.isCurrent()).toBe(false);
		expect(operation.begin().isCurrent()).toBe(true);
	});

	it('aborts both pending and future runs after disposal', () => {
		const operation = new LatestOperation();
		const pending = operation.begin();
		operation.dispose();
		operation.cancel();
		expect(operation.disposed).toBe(true);
		for (const handle of [pending, operation.begin()]) {
			expect(handle.signal.aborted).toBe(true);
			expect(handle.isCurrent()).toBe(false);
		}
	});

	it.each(['success', 'failure'])('ignores a late %s even when work ignores abort', async outcome => {
		const operation = new LatestOperation();
		const published: unknown[] = [];
		async function load(reply: Promise<string>) {
			const run = operation.begin();
			try {
				const value = await reply;
				if (run.isCurrent()) published.push(value);
			} catch (error) {
				if (run.isCurrent()) published.push(error);
			}
		}
		const old = Promise.withResolvers<string>();
		const pending = load(old.promise);
		await load(Promise.resolve('new'));
		if (outcome === 'success') old.resolve('old');
		else old.reject(new Error('old'));
		await pending;
		expect(published).toEqual(['new']);
	});
});
