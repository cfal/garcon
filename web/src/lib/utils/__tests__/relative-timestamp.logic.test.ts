import { afterEach, describe, expect, it } from 'vitest';

import { setFormatLocale } from '../format-locale';
import { formatRelativeTimestamp } from '../relative-timestamp.js';

afterEach(() => setFormatLocale(undefined));

describe('formatRelativeTimestamp', () => {
	it('uses compact relative hour labels', () => {
		expect(
			formatRelativeTimestamp('2026-04-19T05:00:00', new Date('2026-04-19T08:30:00')),
		).toEqual({
			label: '3h ago',
			tooltip: 'Apr 19, 2026, 5:00 AM',
		});
	});

	it('uses compact relative minute labels', () => {
		expect(
			formatRelativeTimestamp('2026-04-19T08:18:00', new Date('2026-04-19T08:30:00')),
		).toEqual({
			label: '12m ago',
			tooltip: 'Apr 19, 2026, 8:18 AM',
		});
	});

	it('uses now for timestamps less than one minute old', () => {
		expect(
			formatRelativeTimestamp('2026-04-19T08:29:30', new Date('2026-04-19T08:30:00')),
		).toEqual({
			label: 'now',
			tooltip: 'Apr 19, 2026, 8:29 AM',
		});
	});

	it('uses compact relative day labels', () => {
		expect(
			formatRelativeTimestamp('2026-04-17T08:30:00', new Date('2026-04-19T08:30:00')),
		).toEqual({
			label: '2d ago',
			tooltip: 'Apr 17, 2026, 8:30 AM',
		});
	});

	it('uses compact relative month labels for older chats', () => {
		expect(
			formatRelativeTimestamp('2026-02-18T08:30:00', new Date('2026-04-20T08:30:00')),
		).toEqual({
			label: '2mo ago',
			tooltip: 'Feb 18, 2026, 8:30 AM',
		});
	});

	it('uses compact relative year labels for old chats', () => {
		expect(
			formatRelativeTimestamp('2025-04-19T08:30:00', new Date('2026-04-19T08:30:00')),
		).toEqual({
			label: '1y ago',
			tooltip: 'Apr 19, 2025, 8:30 AM',
		});
	});

	it('preserves future direction when clock skew is large enough to matter', () => {
		expect(
			formatRelativeTimestamp('2026-04-19T08:35:00', new Date('2026-04-19T08:30:00')),
		).toEqual({
			label: 'in 5m',
			tooltip: 'Apr 19, 2026, 8:35 AM',
		});
	});

	it('formats the tooltip in the selected language', () => {
		setFormatLocale('es');
		expect(
			formatRelativeTimestamp('2026-04-19T05:00:00', new Date('2026-04-19T08:30:00')),
		).toEqual({
			label: 'hace 3 h',
			tooltip: '19 abr 2026, 5:00',
		});
	});

	it('returns null for missing or invalid timestamps', () => {
		expect(formatRelativeTimestamp(null, new Date('2026-04-19T08:00:00'))).toBeNull();
		expect(formatRelativeTimestamp('not-a-date', new Date('2026-04-19T08:00:00'))).toBeNull();
	});
});

describe('formatRelativeTimestamp long form', () => {
	const longOpts = { long: true, justNow: 'just now' };

	it('formats numeric whole-word labels, exact tooltip, month cap and just now for future clock skew', () => {
		setFormatLocale('en');
		const now = new Date('2026-04-19T12:00:00.000Z');
		const label = (ts: string | null) => formatRelativeTimestamp(ts, now, longOpts)?.label;
		expect(label('2026-04-19T11:59:40.000Z')).toBe('just now');
		expect(label('2026-04-19T12:02:00.000Z')).toBe('just now');
		expect(label('2026-04-19T09:00:00.000Z')).toBe('3 hours ago');
		expect(label('2026-04-18T11:00:00.000Z')).toBe('1 day ago');
		expect(label('2026-04-14T12:00:00.000Z')).toBe('5 days ago');
		expect(label('2026-03-15T12:00:00.000Z')).toBe('1 month ago');
		expect(label('2025-04-25T12:00:00.000Z')).toBe('11 months ago');
		expect(label('2025-04-21T12:00:00.000Z')).toBe('11 months ago');
		expect(label('2025-04-19T12:00:00.000Z')).toBe('1 year ago');
		expect(label(null)).toBeUndefined();
		const res = formatRelativeTimestamp('2026-04-14T12:00:00.000Z', now, longOpts);
		expect(res?.tooltip.length).toBeGreaterThan(0);
		expect(res?.tooltip).toContain('2026');
		expect(formatRelativeTimestamp('not-a-date', now, longOpts)).toBeNull();
	});

	it('caps short form at 11 months and keeps existing short labels', () => {
		setFormatLocale('en');
		const now = new Date('2026-04-19T12:00:00.000Z');
		const narrowMonth = new Intl.RelativeTimeFormat('en', {
			numeric: 'always',
			style: 'narrow',
		}).format(-11, 'month');
		for (const days of [360, 362, 364]) {
			const ts = new Date(now.getTime() - days * 86_400_000).toISOString();
			expect(formatRelativeTimestamp(ts, now)?.label).toBe(narrowMonth);
		}
		const yearTs = new Date(now.getTime() - 365 * 86_400_000).toISOString();
		expect(formatRelativeTimestamp(yearTs, now)?.label).not.toBe(narrowMonth);
		expect(formatRelativeTimestamp('2026-04-14T12:00:00.000Z', now)?.label).toBe('5d ago');
	});
});
