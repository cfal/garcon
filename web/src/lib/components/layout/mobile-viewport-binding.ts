import { getNativeKeyboardEnvironment, subscribeNativeKeyboardEnvironment } from '$lib/native/native-keyboard.js';
import {
	computeEffectiveViewportWidth,
	computeMobileViewportMetrics,
	computeMobileViewportWidthMetrics,
	normalizeScale,
	type MobileViewportMetrics,
	type MobileViewportWidthMetrics,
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

const ALL_OVERRIDE_PROPS = [
	...VERTICAL_OVERRIDE_PROPS,
	...HORIZONTAL_OVERRIDE_PROPS,
	'--app-shell-transform',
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
	nativeSoftwareHeight: number;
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

interface MobileViewportFrame {
	metrics: MobileViewportMetrics;
	widthMetrics: MobileViewportWidthMetrics;
	scale: number;
}

interface ViewportTransitionOptions {
	viewport: VisualViewport | null;
	onTransition: () => void;
	onScroll?: () => void;
	onVisibilityChange?: () => void;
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
		a.nativeSoftwareHeight === b.nativeSoftwareHeight &&
		a.innerHeight === b.innerHeight &&
		a.clientWidth === b.clientWidth &&
		a.scrollX === b.scrollX &&
		a.scrollY === b.scrollY &&
		a.editableFocused === b.editableFocused
	);
}

function createSettleProbes(onProbe: () => void, isBlocked?: () => boolean) {
	let timers: ReturnType<typeof setTimeout>[] = [];

	function clear() {
		for (const timer of timers) clearTimeout(timer);
		timers = [];
	}

	function schedule() {
		clear();
		if (isBlocked?.()) return;
		timers = SETTLE_DELAYS_MS.map((delayMs) =>
			setTimeout(() => {
				if (isBlocked?.()) return;
				onProbe();
			}, delayMs),
		);
	}

	return { schedule, clear };
}

function listenForViewportTransitions({
	viewport,
	onTransition,
	onScroll,
	onVisibilityChange,
}: ViewportTransitionOptions): { signal: AbortSignal; dispose: () => void } {
	const controller = new AbortController();
	const { signal } = controller;
	const orientation =
		typeof window.screen?.orientation?.addEventListener === 'function'
			? window.screen.orientation
			: null;
	const rootElement = typeof document !== 'undefined' ? document.documentElement : null;
	let resizeObserver: ResizeObserver | null = null;
	if (typeof ResizeObserver !== 'undefined' && rootElement) {
		resizeObserver = new ResizeObserver(onTransition);
		resizeObserver.observe(rootElement);
	}

	function handleVisibilityChange() {
		onVisibilityChange?.();
		if (document.visibilityState === 'visible') onTransition();
	}

	window.addEventListener('resize', onTransition, { signal });
	window.addEventListener('orientationchange', onTransition, { signal });
	window.addEventListener('pageshow', onTransition, { signal });
	orientation?.addEventListener('change', onTransition, { signal });
	if (typeof document !== 'undefined') {
		document.addEventListener('visibilitychange', handleVisibilityChange, { signal });
	}
	viewport?.addEventListener('resize', onTransition, { signal });
	if (onScroll) viewport?.addEventListener('scroll', onScroll, { signal });

	return {
		signal,
		dispose: () => {
			viewport?.removeEventListener('resize', onTransition);
			if (onScroll) viewport?.removeEventListener('scroll', onScroll);
			controller.abort();
			resizeObserver?.disconnect();
		},
	};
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
	let lastWidth = measureEffectiveViewportWidth();

	function syncWidth() {
		const next = measureEffectiveViewportWidth();
		if (next !== undefined && next !== lastWidth) {
			lastWidth = next;
			onWidth(next);
		}
	}

	const probes = createSettleProbes(syncWidth);

	function handleTransition() {
		syncWidth();
		probes.schedule();
	}

	const transitions = listenForViewportTransitions({
		viewport: window.visualViewport ?? null,
		onTransition: handleTransition,
	});

	return () => {
		probes.clear();
		transitions.dispose();
	};
}

function readRawViewportSnapshot(viewport: VisualViewport, nativeSoftwareHeight: number): RawGeometrySnapshot {
	return {
		nativeSoftwareHeight,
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

function clearViewportOverrides(): void {
	if (typeof document === 'undefined') return;
	const style = document.documentElement.style;
	for (const prop of ALL_OVERRIDE_PROPS) style.removeProperty(prop);
}

function computeMobileViewportFrame(
	raw: RawGeometrySnapshot,
	previousAppHeight: number | null,
): MobileViewportFrame {
	const widthMetrics = computeMobileViewportWidthMetrics({
		windowInnerWidth: raw.innerWidth,
		documentClientWidth: raw.clientWidth,
		visualViewportWidth: raw.visualWidth,
		visualViewportOffsetLeft: raw.visualOffsetLeft,
		visualViewportScale: raw.visualScale,
	});
	const metrics = computeMobileViewportMetrics({
		visualViewportHeight: raw.visualHeight,
		visualViewportOffsetTop: raw.visualOffsetTop,
		visualViewportScale: raw.visualScale,
		windowInnerHeight: raw.innerHeight,
		previousAppHeight,
		editableFocused: raw.editableFocused,
		nativeSoftwareKeyboardHeight: raw.nativeSoftwareHeight,
	});
	return { metrics, widthMetrics, scale: normalizeScale(raw.visualScale) };
}

function removeStyleProperties(style: CSSStyleDeclaration, props: readonly string[]): void {
	for (const prop of props) style.removeProperty(prop);
}

function applyViewportOverrides(
	style: CSSStyleDeclaration | null,
	metrics: MobileViewportMetrics,
	widthMetrics: MobileViewportWidthMetrics,
): void {
	if (!style) return;
	if (metrics.viewportOccluded) {
		style.setProperty('--app-height', `${metrics.appHeight}px`);
		style.setProperty('--app-shell-height', `${metrics.appHeight}px`);
		style.setProperty('--app-viewport-offset-top', `${metrics.viewportOffsetTop}px`);
		style.setProperty('--app-viewport-center-y', `${metrics.viewportCenterY}px`);
	} else {
		removeStyleProperties(style, VERTICAL_OVERRIDE_PROPS);
	}

	if (widthMetrics.constrainedWidth !== null) {
		style.setProperty('--app-width', `${widthMetrics.constrainedWidth}px`);
		style.setProperty('--app-viewport-offset-left', `${widthMetrics.viewportOffsetLeft}px`);
		style.setProperty('--app-viewport-inset-right', `${widthMetrics.viewportInsetRight}px`);
		style.setProperty('--app-viewport-center-x', `${widthMetrics.viewportCenterX}px`);
	} else {
		removeStyleProperties(style, HORIZONTAL_OVERRIDE_PROPS);
	}

	const tx = widthMetrics.constrainedWidth !== null ? widthMetrics.viewportOffsetLeft : 0;
	const ty = metrics.viewportOccluded ? metrics.viewportOffsetTop : 0;
	if (tx > 0 || ty > 0) {
		style.setProperty('--app-shell-transform', `translate3d(${tx}px, ${ty}px, 0)`);
	} else {
		style.removeProperty('--app-shell-transform');
	}
}

function resetUnoccludedWindowScroll(
	metrics: MobileViewportMetrics,
	widthMetrics: MobileViewportWidthMetrics,
	scale: number,
	raw: RawGeometrySnapshot,
): void {
	const targetScrollX = widthMetrics.constrainedWidth === null ? 0 : raw.scrollX;
	if (
		!metrics.viewportOccluded &&
		scale === 1 &&
		(raw.scrollX !== targetScrollX || raw.scrollY !== 0)
	) {
		window.scrollTo?.(targetScrollX, 0);
	}
}

export function bindMobileViewport(
	onMetrics: (metrics: MobileViewportMetrics) => void,
): (() => void) | undefined {
	if (typeof window === 'undefined' || !window.visualViewport) return;
	const viewport = window.visualViewport;
	let frameId: number | null = null;
	let lastAppliedMetrics: MobileViewportMetrics | null = null;
	let lastRawSnapshot: RawGeometrySnapshot | null = null;
	let releaseSuppressed = false;
	const activePointers = new Set<number>();
	let nativeSoftwareHeight = getNativeKeyboardEnvironment()?.softwareHeight ?? 0;
	const unsubscribe = subscribeNativeKeyboardEnvironment(window, ({ softwareHeight }) => {
		if (softwareHeight === nativeSoftwareHeight) return;
		nativeSoftwareHeight = softwareHeight;
		scheduleViewportMetrics();
	});

	function scheduleViewportMetrics() {
		if (frameId !== null) return;
		frameId = requestAnimationFrame(applyViewportMetrics);
	}

	function applyViewportMetrics() {
		frameId = null;
		const raw = readRawViewportSnapshot(viewport, nativeSoftwareHeight);
		const { metrics, widthMetrics, scale } = computeMobileViewportFrame(
			raw,
			lastAppliedMetrics?.appHeight ?? null,
		);
		const windowResized =
			!lastRawSnapshot ||
			raw.innerHeight !== lastRawSnapshot.innerHeight ||
			raw.innerWidth !== lastRawSnapshot.innerWidth;
		if (
			activePointers.size > 0 &&
			lastAppliedMetrics?.viewportOccluded === true &&
			!metrics.viewportOccluded &&
			!metrics.keyboardVisible &&
			!windowResized
		) {
			releaseSuppressed = true;
			applyViewportOverrides(
				typeof document !== 'undefined' ? document.documentElement.style : null,
				lastAppliedMetrics,
				widthMetrics,
			);
			return;
		}

		releaseSuppressed = false;
		lastAppliedMetrics = metrics;
		onMetrics(metrics);
		const style = typeof document !== 'undefined' ? document.documentElement.style : null;
		applyViewportOverrides(style, metrics, widthMetrics);
		resetUnoccludedWindowScroll(metrics, widthMetrics, scale, raw);
		lastRawSnapshot = raw;
	}

	const probes = createSettleProbes(
		() => {
			const current = readRawViewportSnapshot(viewport, nativeSoftwareHeight);
			if (!lastRawSnapshot || !sameRawGeometry(current, lastRawSnapshot)) {
				scheduleViewportMetrics();
			}
		},
		() => activePointers.size > 0,
	);

	function handleTransition() {
		scheduleViewportMetrics();
		probes.schedule();
	}

	function handleReleaseRecheck() {
		probes.schedule();
		if (releaseSuppressed) scheduleViewportMetrics();
	}

	function handleFocusIn() {
		if (isEditableElementFocused() && (!lastRawSnapshot || !lastRawSnapshot.editableFocused)) {
			scheduleViewportMetrics();
		}
		probes.schedule();
	}

	function handlePointerDown(event: PointerEvent) {
		activePointers.add(event.pointerId);
		probes.clear();
	}

	function handlePointerRelease(event: PointerEvent) {
		if (!activePointers.delete(event.pointerId)) return;
		if (activePointers.size === 0) handleReleaseRecheck();
	}

	function handleWindowBlur() {
		if (activePointers.size === 0) return;
		activePointers.clear();
		handleReleaseRecheck();
	}

	scheduleViewportMetrics();
	const transitions = listenForViewportTransitions({
		viewport,
		onTransition: handleTransition,
		onScroll: scheduleViewportMetrics,
		onVisibilityChange: () => {
			activePointers.clear();
		},
	});
	const { signal } = transitions;
	const captureOptions = { signal, capture: true };
	window.addEventListener('pointerdown', handlePointerDown, captureOptions);
	window.addEventListener('pointerup', handlePointerRelease, captureOptions);
	window.addEventListener('pointercancel', handlePointerRelease, captureOptions);
	window.addEventListener('blur', handleWindowBlur, { signal });
	if (typeof document !== 'undefined') {
		document.addEventListener('focusin', handleFocusIn, { signal });
		document.addEventListener('focusout', probes.schedule, { signal });
	}

	return () => {
		if (frameId !== null) cancelAnimationFrame(frameId);
		probes.clear();
		unsubscribe();
		activePointers.clear();
		transitions.dispose();
		clearViewportOverrides();
	};
}
