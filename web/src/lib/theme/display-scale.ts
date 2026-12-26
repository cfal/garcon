export const UI_ZOOM_OPTIONS = [
	'75',
	'80',
	'85',
	'90',
	'95',
	'100',
	'105',
	'110',
	'115',
	'125',
] as const;

export type UiZoomPreference = (typeof UI_ZOOM_OPTIONS)[number];

export const DEFAULT_UI_ZOOM: UiZoomPreference = '100';

export const DISPLAY_DENSITY_OPTIONS = ['compact', 'default', 'comfortable'] as const;

export type DisplayDensityPreference = (typeof DISPLAY_DENSITY_OPTIONS)[number];

export const DEFAULT_DISPLAY_DENSITY: DisplayDensityPreference = 'default';

const DISPLAY_DENSITY_SCALE: Record<DisplayDensityPreference, number> = {
	compact: 0.85,
	default: 1,
	comfortable: 1.15,
};

export function isUiZoomPreference(value: unknown): value is UiZoomPreference {
	return typeof value === 'string' && (UI_ZOOM_OPTIONS as readonly string[]).includes(value);
}

export function parseUiZoomPreference(value: unknown): UiZoomPreference {
	return isUiZoomPreference(value) ? value : DEFAULT_UI_ZOOM;
}

export function uiZoomScale(zoom: UiZoomPreference | undefined): number {
	return Number(parseUiZoomPreference(zoom)) / 100;
}

export function isDisplayDensityPreference(value: unknown): value is DisplayDensityPreference {
	return (
		typeof value === 'string' && (DISPLAY_DENSITY_OPTIONS as readonly string[]).includes(value)
	);
}

export function parseDisplayDensityPreference(value: unknown): DisplayDensityPreference {
	return isDisplayDensityPreference(value) ? value : DEFAULT_DISPLAY_DENSITY;
}

export function displayDensityScale(density: DisplayDensityPreference | undefined): number {
	return DISPLAY_DENSITY_SCALE[parseDisplayDensityPreference(density)];
}

export function readUiZoomScale(root: Document): number {
	const zoom = parseUiZoomPreference(root.documentElement.getAttribute('data-ui-zoom'));
	return uiZoomScale(zoom);
}

export function readDisplayDensityScale(root: Document): number {
	const density = parseDisplayDensityPreference(
		root.documentElement.getAttribute('data-display-density'),
	);
	return displayDensityScale(density);
}

export function readDisplayScale(root: Document): number {
	return readUiZoomScale(root) * readDisplayDensityScale(root);
}

export function observeUiZoomScale(
	root: Document,
	onScale: (scale: number) => void,
): () => void {
	const update = () => onScale(readUiZoomScale(root));
	update();
	if (typeof MutationObserver === 'undefined') return () => {};
	const observer = new MutationObserver(update);
	observer.observe(root.documentElement, {
		attributes: true,
		attributeFilter: ['data-ui-zoom'],
	});
	return () => observer.disconnect();
}

export function observeDisplayMetrics(
	root: Document,
	onChange: (metrics: { uiScale: number; densityScale: number }) => void,
): () => void {
	const update = () =>
		onChange({
			uiScale: readUiZoomScale(root),
			densityScale: readDisplayDensityScale(root),
		});
	update();
	if (typeof MutationObserver === 'undefined') return () => {};
	const observer = new MutationObserver(update);
	observer.observe(root.documentElement, {
		attributes: true,
		attributeFilter: ['data-ui-zoom', 'data-display-density'],
	});
	return () => observer.disconnect();
}

export function observeDisplayScale(
	root: Document,
	onScale: (scale: number) => void,
): () => void {
	return observeDisplayMetrics(root, ({ uiScale, densityScale }) =>
		onScale(uiScale * densityScale),
	);
}
