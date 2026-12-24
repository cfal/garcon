import { describe, expect, it } from 'vitest';
import { normalizeMobileNavigationExtras, withMobileNavigationExtra } from '../mobile-navigation';

describe('mobile navigation extras', () => {
	it('keeps known extras in canonical order without duplicates', () => {
		expect(normalizeMobileNavigationExtras(undefined)).toEqual([]);
		expect(normalizeMobileNavigationExtras('terminal')).toEqual([]);
		expect(normalizeMobileNavigationExtras(['browser', 'chat', 'terminal', 'browser', 1])).toEqual([
			'terminal',
			'browser',
		]);
	});

	it('adds and removes a single extra', () => {
		expect(withMobileNavigationExtra([], 'workflows', true)).toEqual(['workflows']);
		expect(withMobileNavigationExtra(['browser'], 'terminal', true)).toEqual([
			'terminal',
			'browser',
		]);
		expect(withMobileNavigationExtra(['terminal', 'browser'], 'terminal', false)).toEqual([
			'browser',
		]);
		expect(withMobileNavigationExtra(['terminal'], 'terminal', true)).toEqual(['terminal']);
	});
});
