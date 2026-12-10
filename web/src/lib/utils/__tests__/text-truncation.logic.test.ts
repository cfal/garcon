import { describe, expect, it } from 'vitest';
import { dropTrailingHighSurrogate, truncateToLength } from '../text-truncation.js';

describe('truncateToLength', () => {
	it('drops an astral character that straddles the limit instead of splitting it', () => {
		const truncated = truncateToLength(`abc\u{1F600}d`, 4);
		expect(truncated).toBe('abc');
		expect(truncated.isWellFormed()).toBe(true);
		expect(truncateToLength(`\u{1F600}`, 1)).toBe('');
	});

	it('keeps an astral character that ends exactly at the limit', () => {
		expect(truncateToLength(`abc\u{1F600}d`, 5)).toBe(`abc\u{1F600}`);
	});

	it('cuts other text at the limit and leaves short text unchanged', () => {
		expect(truncateToLength('abcdef', 4)).toBe('abcd');
		expect(truncateToLength('abc', 4)).toBe('abc');
		expect(truncateToLength('a\uDC00b', 2)).toBe('a\uDC00');
	});

	it('returns nothing for a limit that is not positive', () => {
		expect(truncateToLength(`\u{1F600}`, 0)).toBe('');
		expect(truncateToLength('abcdef', -1)).toBe('');
		expect(truncateToLength('abcdef', Number.NaN)).toBe('');
	});
});

describe('dropTrailingHighSurrogate', () => {
	it('removes only a high surrogate left at the end', () => {
		expect(dropTrailingHighSurrogate('/repo/\uD83D')).toBe('/repo/');
		expect(dropTrailingHighSurrogate(`/repo/\u{1F600}`)).toBe(`/repo/\u{1F600}`);
		expect(dropTrailingHighSurrogate('')).toBe('');
	});
});
