export const MOBILE_NAVIGATION_EXTRA_VALUES = ['terminal', 'workflows', 'browser'] as const;
export type MobileNavigationExtra = (typeof MOBILE_NAVIGATION_EXTRA_VALUES)[number];

export function normalizeMobileNavigationExtras(value: unknown): MobileNavigationExtra[] {
	if (!Array.isArray(value)) return [];
	return MOBILE_NAVIGATION_EXTRA_VALUES.filter((extra) => value.includes(extra));
}

export function withMobileNavigationExtra(
	extras: readonly MobileNavigationExtra[],
	extra: MobileNavigationExtra,
	shown: boolean,
): MobileNavigationExtra[] {
	return normalizeMobileNavigationExtras(
		shown ? [...extras, extra] : extras.filter((entry) => entry !== extra),
	);
}
