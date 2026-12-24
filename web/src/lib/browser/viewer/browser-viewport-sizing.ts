import { BROWSER_VIEWPORT_LIMITS, type BrowserViewport } from '$shared/browser';

const MAX_FRAME_SCALE = 2;

function clamp(value: number, min: number, max: number): number {
	return Math.min(max, Math.max(min, value));
}

export function viewportForSurface(
	width: number,
	height: number,
	devicePixelRatio: number,
): BrowserViewport | null {
	if (!(width > 0) || !(height > 0)) return null;
	const limits = BROWSER_VIEWPORT_LIMITS;
	const scale = Number.isFinite(devicePixelRatio) && devicePixelRatio > 0 ? devicePixelRatio : 1;
	const cssWidth = clamp(Math.floor(width), limits.minWidth, limits.maxWidth);
	const cssHeight = clamp(Math.floor(height), limits.minHeight, limits.maxHeight);
	const budget = Math.sqrt(limits.maxPhysicalPixels / (cssWidth * cssHeight));
	const capped = clamp(scale, limits.minScale, Math.min(limits.maxScale, MAX_FRAME_SCALE, budget));
	return { width: cssWidth, height: cssHeight, deviceScaleFactor: Math.floor(capped * 100) / 100 };
}

export function sameViewport(left: BrowserViewport, right: BrowserViewport): boolean {
	return (
		left.width === right.width &&
		left.height === right.height &&
		left.deviceScaleFactor === right.deviceScaleFactor
	);
}
