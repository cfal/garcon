import { expect, it } from 'vitest';
import { isUnknownChatTagOutcome } from '../chat-tag-mutation-result';

it('treats interrupted saves as unknown outcomes', () => {
	expect(isUnknownChatTagOutcome(new DOMException('interrupted', 'NetworkError'))).toBe(true);
	expect(isUnknownChatTagOutcome(new Error('invalid'))).toBe(false);
});
