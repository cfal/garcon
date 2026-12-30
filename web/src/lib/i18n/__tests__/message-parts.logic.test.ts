import { describe, expect, it } from 'vitest';
import { messageParts } from '../message-parts';

describe('messageParts', () => {
	it.each([
		['Switch to {name}?', ['Switch to ', '?']],
		['{name}に切り替えますか?', ['', 'に切り替えますか?']],
		['Checkout {name}', ['Checkout ', '']],
	])('splits %s around its styled value', (template, parts) => {
		expect(messageParts((slot) => template.replace('{name}', slot))).toEqual(parts);
	});
});
