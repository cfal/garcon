export function isIosWebKit(): boolean {
	return (
		typeof CSS !== 'undefined' &&
		typeof CSS.supports === 'function' &&
		CSS.supports('-webkit-touch-callout', 'none')
	);
}

export function isAppleTouchWebKit(): boolean {
	if (typeof navigator === 'undefined') return false;
	return (
		/Apple Computer/.test(navigator.vendor) &&
		(/Mobile\/\w+/.test(navigator.userAgent) || navigator.maxTouchPoints > 2)
	);
}
