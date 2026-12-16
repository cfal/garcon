import { render } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import icon from '$lib/assets/favicon.svg';
import GarconMark from '../GarconMark.svelte';

describe('GarconMark', () => {
	it('renders the decorative app icon with caller-provided sizing classes', () => {
		const { container } = render(GarconMark, { props: { class: 'size-8' } });
		const svg = container.querySelector('svg');

		expect(svg?.getAttribute('class')).toContain('size-8');
		expect(svg?.getAttribute('aria-hidden')).toBe('true');
		expect(svg?.querySelector('image')?.getAttribute('href')).toBe(icon);
	});
});
