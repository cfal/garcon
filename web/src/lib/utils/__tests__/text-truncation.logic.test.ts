import { describe, expect, it } from 'vitest';
import { truncateToLength } from '../text-truncation.js';

describe('truncateToLength', () => {
	it('drops an astral character that straddles the limit instead of splitting it', () => {
		const truncated = truncateToLength(`abc\u{1F600}d`, 4);
		expect(truncated).toBe('abc');
		expect(truncated.isWellFormed()).toBe(true);
	});

	it('keeps an astral character that ends exactly at the limit', () => {
		expect(truncateToLength(`abc\u{1F600}d`, 5)).toBe(`abc\u{1F600}`);
	});

	it('cuts other text at the limit and leaves short text unchanged', () => {
		expect(truncateToLength('abcdef', 4)).toBe('abcd');
		expect(truncateToLength('abc', 4)).toBe('abc');
		expect(truncateToLength(`\u{1F600}`, 0)).toBe('');
	});
});
