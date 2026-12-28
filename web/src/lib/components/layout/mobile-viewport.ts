export interface MobileViewportSnapshot {
	visualViewportHeight: number;
	visualViewportOffsetTop: number;
	visualViewportScale?: number;
	windowInnerHeight: number;
	previousAppHeight?: number | null;
	nativeSoftwareKeyboardHeight?: number;
	editableFocused?: boolean;
}

export interface MobileViewportMetrics {
	appHeight: number;
	viewportOffsetTop: number;
	viewportCenterY: number;
	keyboardHeight: number;
	keyboardVisible: boolean;
	viewportOccluded: boolean;
}

export interface MobileViewportWidthSnapshot {
	windowInnerWidth?: number | null;
	documentClientWidth?: number | null;
	visualViewportWidth?: number | null;
	visualViewportOffsetLeft?: number | null;
	visualViewportScale?: number | null;
}

export interface MobileViewportWidthMetrics {
	constrainedWidth: number | null;
	viewportOffsetLeft: number;
	viewportInsetRight: number;
	viewportCenterX: number | null;
}

const MIN_APP_HEIGHT = 160;
const KEYBOARD_VISIBLE_THRESHOLD_PX = 80;
const MIN_APP_WIDTH = 200;
const HORIZONTAL_CONFINEMENT_TOLERANCE_PX = 8;

function finitePositive(value: number | null | undefined): number | null {
	return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : null;
}

export function normalizeScale(value: number | null | undefined): number {
	const positive = finitePositive(value);
	return positive === null ? 1 : Math.max(1, positive);
}

function baseLayoutWidth(snapshot: MobileViewportWidthSnapshot): number | null {
	const windowInnerWidth = finitePositive(snapshot.windowInnerWidth);
	const documentClientWidth = finitePositive(snapshot.documentClientWidth);
	if (windowInnerWidth === null) return documentClientWidth;
	if (documentClientWidth === null) return windowInnerWidth;
	return Math.min(windowInnerWidth, documentClientWidth);
}

function resolveConstrainedWidth(
	baseWidth: number | null,
	visualWidth: number | null,
	scale: number,
): number | null {
	if (
		scale !== 1 ||
		baseWidth === null ||
		visualWidth === null ||
		visualWidth < MIN_APP_WIDTH ||
		baseWidth - visualWidth < HORIZONTAL_CONFINEMENT_TOLERANCE_PX
	) {
		return null;
	}
	return Math.round(visualWidth);
}

export function computeMobileViewportMetrics(
	snapshot: MobileViewportSnapshot,
): MobileViewportMetrics {
	const previousAppHeight = finitePositive(snapshot.previousAppHeight);
	const windowInnerHeight = finitePositive(snapshot.windowInnerHeight);
	const visualViewportHeight = finitePositive(snapshot.visualViewportHeight);
	const rawOffsetTop = finitePositive(snapshot.visualViewportOffsetTop) ?? 0;
	const scale = normalizeScale(snapshot.visualViewportScale);
	const fallbackHeight = previousAppHeight ?? windowInnerHeight ?? MIN_APP_HEIGHT;
	const stableVisualHeight =
		visualViewportHeight && visualViewportHeight >= MIN_APP_HEIGHT
			? visualViewportHeight
			: fallbackHeight;
	const appHeight = Math.round(Math.max(MIN_APP_HEIGHT, stableVisualHeight));
	const maxOffsetTop =
		windowInnerHeight === null
			? Math.round(rawOffsetTop)
			: Math.max(0, Math.round(windowInnerHeight - appHeight));
	const viewportOffsetTop = Math.min(Math.round(rawOffsetTop), maxOffsetTop);
	const keyboardReferenceHeight = visualViewportHeight ?? appHeight;
	const expectedVisualHeight = windowInnerHeight === null ? appHeight : windowInnerHeight / scale;
	const rawOcclusionHeight = Math.max(
		0,
		Math.round(expectedVisualHeight - keyboardReferenceHeight),
		scale === 1 ? viewportOffsetTop : 0,
	);
	const nativeHeight = finitePositive(snapshot.nativeSoftwareKeyboardHeight) ?? 0;
	const visualKeyboardVisible = rawOcclusionHeight >= KEYBOARD_VISIBLE_THRESHOLD_PX;
	const nativeKeyboardVisible = nativeHeight >= KEYBOARD_VISIBLE_THRESHOLD_PX;
	const keyboardVisible = visualKeyboardVisible || nativeKeyboardVisible;
	const viewportOccluded =
		visualKeyboardVisible || (Boolean(snapshot.editableFocused) && scale === 1 && viewportOffsetTop > 0);

	return {
		appHeight,
		viewportOffsetTop,
		viewportCenterY: Math.round(viewportOffsetTop + appHeight / 2),
		keyboardHeight: Math.max(visualKeyboardVisible ? rawOcclusionHeight : 0, nativeKeyboardVisible ? Math.round(nativeHeight) : 0),
		keyboardVisible,
		viewportOccluded,
	};
}

export function computeEffectiveViewportWidth(
	snapshot: MobileViewportWidthSnapshot,
): number | undefined {
	const scale = normalizeScale(snapshot.visualViewportScale);
	const visualWidth = finitePositive(snapshot.visualViewportWidth);
	const baseWidth = baseLayoutWidth(snapshot);
	const constrainedWidth = resolveConstrainedWidth(baseWidth, visualWidth, scale);
	if (constrainedWidth !== null) return constrainedWidth;
	if (baseWidth !== null) return Math.round(baseWidth);
	if (scale !== 1 || visualWidth === null || visualWidth < MIN_APP_WIDTH) return undefined;
	return Math.round(visualWidth);
}

export function computeMobileViewportWidthMetrics(
	snapshot: MobileViewportWidthSnapshot,
): MobileViewportWidthMetrics {
	const baseWidth = baseLayoutWidth(snapshot);
	const visualWidth = finitePositive(snapshot.visualViewportWidth);
	const scale = normalizeScale(snapshot.visualViewportScale);
	const constrainedWidth = resolveConstrainedWidth(baseWidth, visualWidth, scale);

	if (baseWidth === null || constrainedWidth === null) {
		return {
			constrainedWidth: null,
			viewportOffsetLeft: 0,
			viewportInsetRight: 0,
			viewportCenterX: null,
		};
	}

	const rawOffsetLeft = finitePositive(snapshot.visualViewportOffsetLeft) ?? 0;
	const maxOffsetLeft = Math.max(0, Math.round(baseWidth - constrainedWidth));
	const viewportOffsetLeft = Math.min(Math.round(rawOffsetLeft), maxOffsetLeft);
	const viewportInsetRight = Math.max(
		0,
		Math.round(baseWidth - viewportOffsetLeft - constrainedWidth),
	);

	return {
		constrainedWidth,
		viewportOffsetLeft,
		viewportInsetRight,
		viewportCenterX: Math.round(viewportOffsetLeft + constrainedWidth / 2),
	};
}
