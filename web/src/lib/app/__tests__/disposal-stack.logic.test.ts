import { expect, it } from 'vitest';
import { DisposalStack } from '../disposal-stack.js';

it('releases everything in reverse order once and rethrows the first failure', () => {
	const stack = new DisposalStack();
	const calls: number[] = [];
	const failure = new Error('failed release');
	stack.defer(() => {
		calls.push(1);
		throw new Error('later failure');
	});
	stack.defer(() => {
		calls.push(2);
		throw failure;
	});
	stack.defer(() => calls.push(3));

	expect(() => stack.dispose()).toThrow(expect.toSatisfy((error: unknown) => error === failure));
	expect(calls).toEqual([3, 2, 1]);
	stack.dispose();
	expect(calls).toEqual([3, 2, 1]);
});
