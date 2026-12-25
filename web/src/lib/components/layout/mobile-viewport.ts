export interface MobileViewportSnapshot {
	visualViewportHeight: number;
	visualViewportOffsetTop: number;
	visualViewportScale?: number;
	windowInnerHeight: number;
	previousAppHeight?: number | null;
	minAppHeight?: number;
	keyboardVisibleThreshold?: number;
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
	minAppWidth?: number;
	horizontalConfinementThreshold?: number;
}

export interface MobileViewportWidthMetrics {
	layoutWidth: number | null;
	constrainedWidth: number | null;
	viewportOffsetLeft: number;
	viewportInsetRight: number;
	viewportCenterX: number | null;
}

const DEFAULT_MIN_APP_HEIGHT = 160;
const DEFAULT_KEYBOARD_VISIBLE_THRESHOLD = 80;
const DEFAULT_MIN_APP_WIDTH = 200;
const DEFAULT_HORIZONTAL_CONFINEMENT_THRESHOLD = 8;

function finitePositive(value: number | null | undefined): number | null {
	return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : null;
}

export function computeMobileViewportMetrics(
	snapshot: MobileViewportSnapshot,
): MobileViewportMetrics {
	const minAppHeight = snapshot.minAppHeight ?? DEFAULT_MIN_APP_HEIGHT;
	const keyboardVisibleThreshold =
		snapshot.keyboardVisibleThreshold ?? DEFAULT_KEYBOARD_VISIBLE_THRESHOLD;
	const previousAppHeight = finitePositive(snapshot.previousAppHeight);
	const windowInnerHeight = finitePositive(snapshot.windowInnerHeight);
	const visualViewportHeight = finitePositive(snapshot.visualViewportHeight);
	const rawOffsetTop = finitePositive(snapshot.visualViewportOffsetTop) ?? 0;
	const scale = Math.max(1, finitePositive(snapshot.visualViewportScale) ?? 1);
	const fallbackHeight = previousAppHeight ?? windowInnerHeight ?? minAppHeight;
	const stableVisualHeight =
		visualViewportHeight && visualViewportHeight >= minAppHeight
			? visualViewportHeight
			: fallbackHeight;
	const appHeight = Math.round(Math.max(minAppHeight, stableVisualHeight));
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
	const keyboardVisible = rawOcclusionHeight >= keyboardVisibleThreshold;
	const viewportOccluded =
		keyboardVisible ||
		(Boolean(snapshot.editableFocused) && scale === 1 && viewportOffsetTop > 0);

	return {
		appHeight,
		viewportOffsetTop,
		viewportCenterY: Math.round(viewportOffsetTop + appHeight / 2),
		keyboardHeight: keyboardVisible ? rawOcclusionHeight : 0,
		keyboardVisible,
		viewportOccluded,
	};
}

export function computeEffectiveViewportWidth(
	snapshot: MobileViewportWidthSnapshot,
): number | undefined {
	const scale = Math.max(1, finitePositive(snapshot.visualViewportScale) ?? 1);
	const candidates: number[] = [];
	const windowInnerWidth = finitePositive(snapshot.windowInnerWidth);
	if (windowInnerWidth !== null) candidates.push(windowInnerWidth);
	const documentClientWidth = finitePositive(snapshot.documentClientWidth);
	if (documentClientWidth !== null) candidates.push(documentClientWidth);
	if (scale === 1) {
		const visualViewportWidth = finitePositive(snapshot.visualViewportWidth);
		if (visualViewportWidth !== null) candidates.push(visualViewportWidth);
	}
	if (candidates.length === 0) return undefined;
	return Math.round(Math.min(...candidates));
}

export function computeMobileViewportWidthMetrics(
	snapshot: MobileViewportWidthSnapshot,
): MobileViewportWidthMetrics {
	const minAppWidth = snapshot.minAppWidth ?? DEFAULT_MIN_APP_WIDTH;
	const threshold =
		snapshot.horizontalConfinementThreshold ?? DEFAULT_HORIZONTAL_CONFINEMENT_THRESHOLD;
	const windowInnerWidth = finitePositive(snapshot.windowInnerWidth);
	const documentClientWidth = finitePositive(snapshot.documentClientWidth);
	const baseCandidates = [windowInnerWidth, documentClientWidth].filter(
		(value): value is number => value !== null,
	);
	const baseWidth = baseCandidates.length > 0 ? Math.min(...baseCandidates) : null;
	const layoutWidth = baseWidth === null ? null : Math.round(baseWidth);
	const visualWidth = finitePositive(snapshot.visualViewportWidth);
	const rawOffsetLeft = finitePositive(snapshot.visualViewportOffsetLeft) ?? 0;
	const scale = Math.max(1, finitePositive(snapshot.visualViewportScale) ?? 1);

	if (
		scale !== 1 ||
		baseWidth === null ||
		visualWidth === null ||
		visualWidth < minAppWidth ||
		baseWidth - visualWidth < threshold
	) {
		return {
			layoutWidth,
			constrainedWidth: null,
			viewportOffsetLeft: 0,
			viewportInsetRight: 0,
			viewportCenterX: null,
		};
	}

	const constrainedWidth = Math.round(visualWidth);
	const maxOffsetLeft = Math.max(0, Math.round(baseWidth - constrainedWidth));
	const viewportOffsetLeft = Math.min(Math.round(rawOffsetLeft), maxOffsetLeft);
	const viewportInsetRight = Math.max(0, Math.round(baseWidth - viewportOffsetLeft - constrainedWidth));

	return {
		layoutWidth,
		constrainedWidth,
		viewportOffsetLeft,
		viewportInsetRight,
		viewportCenterX: Math.round(viewportOffsetLeft + constrainedWidth / 2),
	};
}
