import { expect, it } from 'vitest';
import { DisposalStack } from '../disposal-stack.js';

it('releases in reverse order once and rethrows a single failure unchanged', () => {
	const stack = new DisposalStack();
	const calls: number[] = [];
	const failure = new Error('failed release');
	stack.defer(() => calls.push(1));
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

it('collects every failure in disposal order', () => {
	const stack = new DisposalStack();
	const first = new Error('first');
	const second = new Error('second');
	stack.defer(() => { throw second; });
	stack.defer(() => { throw first; });

	expect(() => stack.dispose()).toThrow(expect.toSatisfy((error: unknown) =>
		error instanceof AggregateError && error.errors.length === 2 &&
		error.errors[0] === first && error.errors[1] === second,
	));
	stack.dispose();
});
