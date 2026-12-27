import { expect, it } from 'vitest';
import { formatRequestErrorMessage } from '../request-error-message';

it('localizes transport errors and preserves application messages', () => {
	expect(formatRequestErrorMessage(new DOMException('raw', 'TimeoutError'))).toBe('The request timed out. Please try again.');
	expect(formatRequestErrorMessage(new DOMException('raw', 'NetworkError'))).toBe('The connection was interrupted. Please try again.');
	expect(formatRequestErrorMessage(new Error('invalid'))).toBe('invalid');
	expect(formatRequestErrorMessage(null, 'fallback')).toBe('fallback');
});
