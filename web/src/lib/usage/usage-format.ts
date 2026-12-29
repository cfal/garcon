import { formatLocale } from '$lib/utils/format-locale';
import type { UsageChartAxis } from './usage-chart-geometry';

const DAY_SHORT: Intl.DateTimeFormatOptions = { month: 'short', day: 'numeric' };
const DAY_LONG: Intl.DateTimeFormatOptions = { ...DAY_SHORT, weekday: 'short' };
const DAY_WITH_YEAR: Intl.DateTimeFormatOptions = { ...DAY_SHORT, year: 'numeric' };

interface UsageFormatters {
	readonly currency: Intl.NumberFormat;
	readonly currencyWhole: Intl.NumberFormat;
	readonly compactCurrency: Intl.NumberFormat;
	readonly integer: Intl.NumberFormat;
	readonly dayShort: Intl.DateTimeFormat;
	readonly dayLong: Intl.DateTimeFormat;
	readonly dayWithYear: Intl.DateTimeFormat;
}

const formatters = new Map<string, UsageFormatters>();
const percentFormatters = new Map<string, Intl.NumberFormat>();
const tokenFormatters = new Map<string, Intl.NumberFormat>();

function currentLocale(): string {
	return formatLocale() ?? 'en-US';
}

function getFormatters(): UsageFormatters {
	const locale = currentLocale();
	let cached = formatters.get(locale);
	if (!cached) {
		cached = {
			currency: new Intl.NumberFormat(locale, {
				style: 'currency',
				currency: 'USD',
				minimumFractionDigits: 2,
				maximumFractionDigits: 2,
			}),
			currencyWhole: new Intl.NumberFormat(locale, {
				style: 'currency',
				currency: 'USD',
				minimumFractionDigits: 0,
				maximumFractionDigits: 0,
			}),
			compactCurrency: new Intl.NumberFormat(locale, {
				style: 'currency',
				currency: 'USD',
				notation: 'compact',
				maximumFractionDigits: 1,
			}),
			integer: new Intl.NumberFormat(locale),
			dayShort: new Intl.DateTimeFormat(locale, { ...DAY_SHORT, timeZone: 'UTC' }),
			dayLong: new Intl.DateTimeFormat(locale, { ...DAY_LONG, timeZone: 'UTC' }),
			dayWithYear: new Intl.DateTimeFormat(locale, { ...DAY_WITH_YEAR, timeZone: 'UTC' }),
		};
		formatters.set(locale, cached);
	}
	return cached;
}

function percentFormatter(digits: number): Intl.NumberFormat {
	const key = `${currentLocale()}:${digits}`;
	let cached = percentFormatters.get(key);
	if (!cached) {
		cached = new Intl.NumberFormat(currentLocale(), {
			style: 'percent',
			minimumFractionDigits: digits,
			maximumFractionDigits: digits,
		});
		percentFormatters.set(key, cached);
	}
	return cached;
}

function tokenFormatter(digits: number): Intl.NumberFormat {
	const key = `${currentLocale()}:${digits}`;
	let cached = tokenFormatters.get(key);
	if (!cached) {
		cached = new Intl.NumberFormat(currentLocale(), {
			useGrouping: false,
			minimumFractionDigits: 0,
			maximumFractionDigits: digits,
		});
		tokenFormatters.set(key, cached);
	}
	return cached;
}

export function formatUsd(value: number): string {
	const current = getFormatters();
	if (value > 0 && value < 0.005) return `<${current.currency.format(0.01)}`;
	return current.currency.format(value);
}

export function formatUsdAxis(value: number): string {
	const current = getFormatters();
	if (value >= 1000) return current.compactCurrency.format(value);
	return Number.isInteger(value)
		? current.currencyWhole.format(value)
		: current.currency.format(value);
}

export const USD_AXIS: UsageChartAxis = { format: formatUsdAxis, minStep: 0.01 };
export const TOKEN_AXIS: UsageChartAxis = { format: formatTokens, minStep: 1 };

export function formatTokens(value: number): string {
	const abs = Math.abs(value);
	if (abs >= 1e12) return `${trimFraction(value / 1e12)}T`;
	if (abs >= 1e9) return `${trimFraction(value / 1e9)}B`;
	if (abs >= 1e6) return `${trimFraction(value / 1e6)}M`;
	if (abs >= 1e3) return `${trimFraction(value / 1e3)}K`;
	return getFormatters().integer.format(Math.round(value));
}

export function formatCount(value: number): string {
	return getFormatters().integer.format(Math.round(value));
}

export function formatPercent(share: number, digits = 1): string {
	const percent = share * 100;
	const smallest = 10 ** -digits;
	const formatter = percentFormatter(digits);
	if (percent > 0 && percent < smallest) return `<${formatter.format(smallest / 100)}`;
	return formatter.format(share);
}

function formatDay(day: string, options: 'dayShort' | 'dayLong' | 'dayWithYear'): string {
	const time = Date.parse(`${day}T00:00:00Z`);
	if (Number.isNaN(time)) return day;
	return getFormatters()[options].format(time);
}

export function formatDayShort(day: string): string {
	return formatDay(day, 'dayShort');
}

export function formatDayLong(day: string): string {
	return formatDay(day, 'dayLong');
}

export function formatDayWithYear(day: string): string {
	return formatDay(day, 'dayWithYear');
}

function trimFraction(value: number): string {
	const abs = Math.abs(value);
	const digits = abs >= 100 ? 0 : abs >= 10 ? 1 : 2;
	return tokenFormatter(digits).format(value);
}
