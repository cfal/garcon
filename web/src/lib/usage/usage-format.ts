import { perFormatLocale } from '$lib/utils/format-locale';
import type { UsageChartAxis } from './usage-chart-geometry';

const USD: Intl.NumberFormatOptions = { style: 'currency', currency: 'USD' };
const DAY: Intl.DateTimeFormatOptions = { month: 'short', day: 'numeric', timeZone: 'UTC' };

const formatters = perFormatLocale((locale = 'en-US') => ({
	currency: new Intl.NumberFormat(locale, USD),
	currencyWhole: new Intl.NumberFormat(locale, { ...USD, maximumFractionDigits: 0 }),
	compactCurrency: new Intl.NumberFormat(locale, {
		...USD,
		notation: 'compact',
		maximumFractionDigits: 1,
	}),
	integer: new Intl.NumberFormat(locale),
	percent: new Intl.NumberFormat(locale, {
		style: 'percent',
		minimumFractionDigits: 1,
		maximumFractionDigits: 1,
	}),
	abbreviated: new Intl.NumberFormat(locale, {
		useGrouping: false,
		maximumFractionDigits: 0,
		maximumSignificantDigits: 3,
		roundingPriority: 'morePrecision',
	}),
	dayShort: new Intl.DateTimeFormat(locale, DAY),
	dayLong: new Intl.DateTimeFormat(locale, { ...DAY, weekday: 'short' }),
	dayWithYear: new Intl.DateTimeFormat(locale, { ...DAY, year: 'numeric' }),
}));

export function formatUsd(value: number): string {
	const { currency } = formatters();
	return value > 0 && value < 0.005 ? `<${currency.format(0.01)}` : currency.format(value);
}

export function formatUsdAxis(value: number): string {
	const { compactCurrency, currency, currencyWhole } = formatters();
	if (value >= 1000) return compactCurrency.format(value);
	return (Number.isInteger(value) ? currencyWhole : currency).format(value);
}

export const USD_AXIS: UsageChartAxis = { format: formatUsdAxis, minStep: 0.01 };
export const TOKEN_AXIS: UsageChartAxis = { format: formatTokens, minStep: 1 };

export function formatTokens(value: number): string {
	const abs = Math.abs(value);
	const { abbreviated, integer } = formatters();
	if (abs >= 1e12) return `${abbreviated.format(value / 1e12)}T`;
	if (abs >= 1e9) return `${abbreviated.format(value / 1e9)}B`;
	if (abs >= 1e6) return `${abbreviated.format(value / 1e6)}M`;
	if (abs >= 1e3) return `${abbreviated.format(value / 1e3)}K`;
	return integer.format(Math.round(value));
}

export function formatCount(value: number): string {
	return formatters().integer.format(Math.round(value));
}

export function formatPercent(share: number): string {
	const { percent } = formatters();
	return share > 0 && share < 0.001 ? `<${percent.format(0.001)}` : percent.format(share);
}

function formatDay(day: string, formatter: Intl.DateTimeFormat): string {
	const time = Date.parse(`${day}T00:00:00Z`);
	return Number.isNaN(time) ? day : formatter.format(time);
}

export function formatDayShort(day: string): string {
	return formatDay(day, formatters().dayShort);
}

export function formatDayLong(day: string): string {
	return formatDay(day, formatters().dayLong);
}

export function formatDayWithYear(day: string): string {
	return formatDay(day, formatters().dayWithYear);
}
