import {
	computeEffectiveViewportWidth,
	computeMobileViewportMetrics,
	computeMobileViewportWidthMetrics,
	type MobileViewportMetrics,
} from './mobile-viewport';

const SETTLE_DELAYS_MS = [150, 350] as const;

const VERTICAL_OVERRIDE_PROPS = [
	'--app-height',
	'--app-shell-height',
	'--app-viewport-offset-top',
	'--app-viewport-center-y',
] as const;

const HORIZONTAL_OVERRIDE_PROPS = [
	'--app-width',
	'--app-viewport-offset-left',
	'--app-viewport-inset-right',
	'--app-viewport-center-x',
] as const;

const NON_TEXT_INPUT_TYPES = new Set([
	'button',
	'checkbox',
	'color',
	'file',
	'hidden',
	'image',
	'radio',
	'range',
	'reset',
	'submit',
]);

interface RawGeometrySnapshot {
	visualHeight: number;
	visualOffsetTop: number;
	visualWidth: number;
	visualOffsetLeft: number;
	visualScale: number;
	innerWidth: number;
	innerHeight: number;
	clientWidth: number;
	scrollX: number;
	scrollY: number;
	editableFocused: boolean;
}

function finiteOrZero(value: unknown): number {
	return typeof value === 'number' && Number.isFinite(value) ? value : 0;
}

function isEditableElementFocused(): boolean {
	if (typeof document === 'undefined') return false;
	const active = document.activeElement;
	if (!(active instanceof HTMLElement)) return false;
	const contentEditable = active.getAttribute('contenteditable')?.toLowerCase();
	if (
		active.isContentEditable ||
		contentEditable === '' ||
		contentEditable === 'true' ||
		contentEditable === 'plaintext-only'
	) {
		return true;
	}
	if (active instanceof HTMLTextAreaElement) return !active.readOnly && !active.disabled;
	if (active instanceof HTMLInputElement) {
		return !active.readOnly && !active.disabled && !NON_TEXT_INPUT_TYPES.has(active.type);
	}
	return false;
}

function readDocumentClientWidth(): number | undefined {
	if (typeof document === 'undefined') return undefined;
	return document.documentElement?.clientWidth;
}

function sameRawGeometry(a: RawGeometrySnapshot, b: RawGeometrySnapshot): boolean {
	return (
		a.visualHeight === b.visualHeight &&
		a.visualOffsetTop === b.visualOffsetTop &&
		a.visualWidth === b.visualWidth &&
		a.visualOffsetLeft === b.visualOffsetLeft &&
		a.visualScale === b.visualScale &&
		a.innerWidth === b.innerWidth &&
		a.innerHeight === b.innerHeight &&
		a.clientWidth === b.clientWidth &&
		a.scrollX === b.scrollX &&
		a.scrollY === b.scrollY &&
		a.editableFocused === b.editableFocused
	);
}

export function measureEffectiveViewportWidth(): number | undefined {
	if (typeof window === 'undefined') return undefined;
	return computeEffectiveViewportWidth({
		windowInnerWidth: window.innerWidth,
		documentClientWidth: readDocumentClientWidth(),
		visualViewportWidth: window.visualViewport?.width,
		visualViewportScale: window.visualViewport?.scale,
	});
}

export function bindViewportWidth(onWidth: (width: number) => void): (() => void) | undefined {
	if (typeof window === 'undefined') return undefined;
	const viewport = window.visualViewport ?? null;
	const orientation =
		typeof window.screen?.orientation?.addEventListener === 'function'
			? window.screen.orientation
			: null;
	const rootElement = typeof document !== 'undefined' ? document.documentElement : null;
	let lastWidth = measureEffectiveViewportWidth();
	let settleTimers: ReturnType<typeof setTimeout>[] = [];

	function clearSettleTimers() {
		for (const timer of settleTimers) clearTimeout(timer);
		settleTimers = [];
	}

	function syncWidth() {
		const next = measureEffectiveViewportWidth();
		if (next !== undefined && next !== lastWidth) {
			lastWidth = next;
			onWidth(next);
		}
	}

	function scheduleSettleProbes() {
		clearSettleTimers();
		settleTimers = SETTLE_DELAYS_MS.map((delayMs) =>
			setTimeout(() => {
				syncWidth();
			}, delayMs),
		);
	}

	function handleTransition() {
		syncWidth();
		scheduleSettleProbes();
	}

	function handleVisibilityChange() {
		if (document.visibilityState === 'visible') handleTransition();
	}

	let resizeObserver: ResizeObserver | null = null;
	if (typeof ResizeObserver !== 'undefined' && rootElement) {
		resizeObserver = new ResizeObserver(handleTransition);
		resizeObserver.observe(rootElement);
	}

	window.addEventListener('resize', handleTransition);
	window.addEventListener('orientationchange', handleTransition);
	window.addEventListener('pageshow', handleTransition);
	orientation?.addEventListener('change', handleTransition);
	if (typeof document !== 'undefined') {
		document.addEventListener('visibilitychange', handleVisibilityChange);
	}
	viewport?.addEventListener('resize', handleTransition);

	return () => {
		clearSettleTimers();
		resizeObserver?.disconnect();
		window.removeEventListener('resize', handleTransition);
		window.removeEventListener('orientationchange', handleTransition);
		window.removeEventListener('pageshow', handleTransition);
		orientation?.removeEventListener('change', handleTransition);
		if (typeof document !== 'undefined') {
			document.removeEventListener('visibilitychange', handleVisibilityChange);
		}
		viewport?.removeEventListener('resize', handleTransition);
	};
}

export function bindMobileViewport(
	onMetrics: (metrics: MobileViewportMetrics) => void,
): (() => void) | undefined {
	if (typeof window === 'undefined' || !window.visualViewport) return;
	const viewport = window.visualViewport;
	const orientation =
		typeof window.screen?.orientation?.addEventListener === 'function'
			? window.screen.orientation
			: null;
	let frameId: number | null = null;
	let previousAppHeight: number | null = null;
	let lastRawSnapshot: RawGeometrySnapshot | null = null;
	let settleTimers: ReturnType<typeof setTimeout>[] = [];
	const activePointers = new Set<number>();

	function clearSettleTimers() {
		for (const timer of settleTimers) clearTimeout(timer);
		settleTimers = [];
	}

	function readRawSnapshot(): RawGeometrySnapshot {
		return {
			visualHeight: finiteOrZero(viewport.height),
			visualOffsetTop: finiteOrZero(viewport.offsetTop),
			visualWidth: finiteOrZero(viewport.width),
			visualOffsetLeft: finiteOrZero(viewport.offsetLeft),
			visualScale: finiteOrZero(viewport.scale),
			innerWidth: finiteOrZero(window.innerWidth),
			innerHeight: finiteOrZero(window.innerHeight),
			clientWidth: finiteOrZero(readDocumentClientWidth()),
			scrollX: finiteOrZero(window.scrollX),
			scrollY: finiteOrZero(window.scrollY),
			editableFocused: isEditableElementFocused(),
		};
	}

	function clearProps(props: readonly string[]) {
		if (typeof document === 'undefined') return;
		const style = document.documentElement.style;
		for (const prop of props) style.removeProperty(prop);
	}

	function clearViewportOverrides() {
		clearProps(VERTICAL_OVERRIDE_PROPS);
		clearProps(HORIZONTAL_OVERRIDE_PROPS);
		if (typeof document !== 'undefined') {
			document.documentElement.style.removeProperty('--app-shell-transform');
		}
	}

	function applyViewportMetrics() {
		frameId = null;
		const innerHeight = window.innerHeight;
		const visualHeight = viewport.height;
		const visualOffsetTop = viewport.offsetTop;
		const visualScale = viewport.scale;
		const scale =
			typeof visualScale === 'number' && Number.isFinite(visualScale) && visualScale > 0
				? Math.max(1, visualScale)
				: 1;

		const widthMetrics = computeMobileViewportWidthMetrics({
			windowInnerWidth: window.innerWidth,
			documentClientWidth: readDocumentClientWidth(),
			visualViewportWidth: viewport.width,
			visualViewportOffsetLeft: viewport.offsetLeft,
			visualViewportScale: visualScale,
		});

		const editableFocused = isEditableElementFocused();
		const metrics = computeMobileViewportMetrics({
			visualViewportHeight: visualHeight,
			visualViewportOffsetTop: visualOffsetTop,
			visualViewportScale: visualScale,
			windowInnerHeight: innerHeight,
			previousAppHeight,
			editableFocused,
		});
		previousAppHeight = metrics.appHeight;
		onMetrics(metrics);

		const style = typeof document !== 'undefined' ? document.documentElement.style : null;
		if (!metrics.viewportOccluded) {
			clearProps(VERTICAL_OVERRIDE_PROPS);
		} else if (style) {
			style.setProperty('--app-height', `${metrics.appHeight}px`);
			style.setProperty('--app-shell-height', `${metrics.appHeight}px`);
			style.setProperty('--app-viewport-offset-top', `${metrics.viewportOffsetTop}px`);
			style.setProperty('--app-viewport-center-y', `${metrics.viewportCenterY}px`);
		}

		if (widthMetrics.constrainedWidth === null) {
			clearProps(HORIZONTAL_OVERRIDE_PROPS);
		} else if (style) {
			style.setProperty('--app-width', `${widthMetrics.constrainedWidth}px`);
			style.setProperty('--app-viewport-offset-left', `${widthMetrics.viewportOffsetLeft}px`);
			style.setProperty('--app-viewport-inset-right', `${widthMetrics.viewportInsetRight}px`);
			style.setProperty('--app-viewport-center-x', `${widthMetrics.viewportCenterX}px`);
		}

		if (style) {
			const tx = widthMetrics.constrainedWidth !== null ? widthMetrics.viewportOffsetLeft : 0;
			const ty = metrics.viewportOccluded ? metrics.viewportOffsetTop : 0;
			if (tx > 0 || ty > 0) {
				style.setProperty('--app-shell-transform', `translate3d(${tx}px, ${ty}px, 0)`);
			} else {
				style.removeProperty('--app-shell-transform');
			}
		}

		const scrollX = finiteOrZero(window.scrollX);
		const scrollY = finiteOrZero(window.scrollY);
		const targetScrollX = widthMetrics.constrainedWidth === null ? 0 : scrollX;
		if (
			!metrics.viewportOccluded &&
			scale === 1 &&
			(scrollX !== targetScrollX || scrollY !== 0)
		) {
			window.scrollTo?.(targetScrollX, 0);
		}

		lastRawSnapshot = readRawSnapshot();
	}

	function scheduleViewportMetrics() {
		if (frameId !== null) return;
		frameId = requestAnimationFrame(applyViewportMetrics);
	}

	function scheduleSettleProbes() {
		clearSettleTimers();
		if (activePointers.size > 0) return;
		settleTimers = SETTLE_DELAYS_MS.map((delayMs) =>
			setTimeout(() => {
				if (activePointers.size > 0) return;
				const current = readRawSnapshot();
				if (!lastRawSnapshot || !sameRawGeometry(current, lastRawSnapshot)) {
					scheduleViewportMetrics();
				}
			}, delayMs),
		);
	}

	function handleViewportTransition() {
		scheduleViewportMetrics();
		scheduleSettleProbes();
	}

	function handleVisibilityChange() {
		activePointers.clear();
		if (document.visibilityState === 'visible') handleViewportTransition();
	}

	function handleFocusIn() {
		if (isEditableElementFocused() && (!lastRawSnapshot || !lastRawSnapshot.editableFocused)) {
			scheduleViewportMetrics();
		}
		scheduleSettleProbes();
	}

	function handlePointerDown(event: PointerEvent) {
		activePointers.add(event.pointerId);
		clearSettleTimers();
	}

	function handlePointerRelease(event: PointerEvent) {
		if (!activePointers.delete(event.pointerId)) return;
		if (activePointers.size === 0) scheduleSettleProbes();
	}

	function handleWindowBlur() {
		if (activePointers.size === 0) return;
		activePointers.clear();
		scheduleSettleProbes();
	}

	scheduleViewportMetrics();
	viewport.addEventListener('resize', handleViewportTransition);
	viewport.addEventListener('scroll', scheduleViewportMetrics);
	window.addEventListener('resize', handleViewportTransition);
	window.addEventListener('orientationchange', handleViewportTransition);
	window.addEventListener('pageshow', handleViewportTransition);
	window.addEventListener('pointerdown', handlePointerDown, true);
	window.addEventListener('pointerup', handlePointerRelease, true);
	window.addEventListener('pointercancel', handlePointerRelease, true);
	window.addEventListener('blur', handleWindowBlur);
	orientation?.addEventListener('change', handleViewportTransition);
	if (typeof document !== 'undefined') {
		document.addEventListener('visibilitychange', handleVisibilityChange);
		document.addEventListener('focusin', handleFocusIn);
		document.addEventListener('focusout', scheduleSettleProbes);
	}
	return () => {
		if (frameId !== null) cancelAnimationFrame(frameId);
		clearSettleTimers();
		activePointers.clear();
		viewport.removeEventListener('resize', handleViewportTransition);
		viewport.removeEventListener('scroll', scheduleViewportMetrics);
		window.removeEventListener('resize', handleViewportTransition);
		window.removeEventListener('orientationchange', handleViewportTransition);
		window.removeEventListener('pageshow', handleViewportTransition);
		window.removeEventListener('pointerdown', handlePointerDown, true);
		window.removeEventListener('pointerup', handlePointerRelease, true);
		window.removeEventListener('pointercancel', handlePointerRelease, true);
		window.removeEventListener('blur', handleWindowBlur);
		orientation?.removeEventListener('change', handleViewportTransition);
		if (typeof document !== 'undefined') {
			document.removeEventListener('visibilitychange', handleVisibilityChange);
			document.removeEventListener('focusin', handleFocusIn);
			document.removeEventListener('focusout', scheduleSettleProbes);
		}
		clearViewportOverrides();
	};
}
