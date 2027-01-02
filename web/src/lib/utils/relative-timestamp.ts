import { perFormatLocale } from './format-locale';

export interface RelativeTimestamp {
	label: string;
	tooltip: string;
}

const formatters = perFormatLocale((locale) => ({
	dateTime: new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeStyle: 'short' }),
	relative: new Intl.RelativeTimeFormat(locale, { numeric: 'always', style: 'narrow' }),
	now: new Intl.RelativeTimeFormat(locale, { numeric: 'auto', style: 'narrow' }),
	relativeLong: new Intl.RelativeTimeFormat(locale, { numeric: 'always', style: 'long' }),
}));

const SECOND_MS = 1_000;
const MINUTE_MS = 60 * SECOND_MS;
const HOUR_MS = 60 * MINUTE_MS;
const DAY_MS = 24 * HOUR_MS;
const MONTH_MS = 30 * DAY_MS;
const YEAR_MS = 365 * DAY_MS;

interface RelativeTimeBucket {
	maxMs: number;
	divisorMs: number;
	unit: Intl.RelativeTimeFormatUnit;
}

const RELATIVE_TIME_BUCKETS: RelativeTimeBucket[] = [
	{ maxMs: HOUR_MS, divisorMs: MINUTE_MS, unit: 'minute' },
	{ maxMs: DAY_MS, divisorMs: HOUR_MS, unit: 'hour' },
	{ maxMs: MONTH_MS, divisorMs: DAY_MS, unit: 'day' },
	{ maxMs: YEAR_MS, divisorMs: MONTH_MS, unit: 'month' },
	{ maxMs: Number.POSITIVE_INFINITY, divisorMs: YEAR_MS, unit: 'year' },
];

function formatRelative(
	timestamp: Date,
	currentTime: Date,
	long: boolean,
	justNow: string,
): string {
	const elapsedMs = currentTime.getTime() - timestamp.getTime();
	if (long && elapsedMs <= 0) return justNow;
	const absoluteElapsedMs = Math.abs(elapsedMs);
	if (absoluteElapsedMs < MINUTE_MS) {
		return long ? justNow : formatters().now.format(0, 'second');
	}
	const bucket =
		RELATIVE_TIME_BUCKETS.find((candidate) => absoluteElapsedMs < candidate.maxMs) ??
		RELATIVE_TIME_BUCKETS[RELATIVE_TIME_BUCKETS.length - 1]!;
	const raw = Math.floor(absoluteElapsedMs / bucket.divisorMs);
	const count = Math.max(1, bucket.unit === 'month' ? Math.min(11, raw) : raw);
	const signedCount = elapsedMs < 0 ? count : -count;
	return long
		? formatters().relativeLong.format(signedCount, bucket.unit)
		: formatters().relative.format(signedCount, bucket.unit);
}

export function formatRelativeTimestamp(
	timestamp: string | null | undefined,
	currentTime: Date,
	opts?: { long?: boolean; justNow?: string },
): RelativeTimestamp | null {
	if (!timestamp) return null;
	const parsed = new Date(timestamp);
	if (Number.isNaN(parsed.getTime())) return null;
	const long = opts?.long ?? false;
	return {
		label: formatRelative(parsed, currentTime, long, opts?.justNow ?? ''),
		tooltip: formatters().dateTime.format(parsed),
	};
}
