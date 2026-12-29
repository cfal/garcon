import { untrack } from 'svelte';
import {
	calculateFitScale,
	captureZoomAnchor,
	clampZoomScale,
	distance,
	midpoint,
	restoreZoomAnchor,
	type ZoomAnchor,
	type ZoomPoint,
	type ZoomSize,
} from '$lib/components/shared/zoom-viewport.js';

export interface ZoomViewerOptions {
	open: boolean;
	source: string;
	revision?: string;
	onOpenChange: (open: boolean) => void;
}

const ZOOM_STEP = 0.25;
const ZOOM_MIN = 0.05;
const ZOOM_MAX = 5;
const FIT_ZOOM_MIN = 0;
const VIEWPORT_PADDING = 24;

export class ZoomViewer {
	private zoom = $state(1);
	private gestureZoomMin = $state(ZOOM_MIN);
	viewportElement = $state<HTMLDivElement | null>(null);
	stageElement = $state<HTMLDivElement | null>(null);
	private viewportSize = $state<ZoomSize>({ width: 1, height: 1 });
	private contentSize = $state<ZoomSize>({ width: 1, height: 1 });
	private viewMode = $state<'fit' | 'manual'>('fit');
	dragging = $state(false);
	pinching = $state(false);
	private dragOriginX = 0;
	private dragOriginY = 0;
	private scrollOriginLeft = 0;
	private scrollOriginTop = 0;
	private panPointerId: number | null = null;
	private zoomFrame: number | null = null;
	private pendingZoomAnchor: ZoomAnchor | null = null;
	private displayedSource: string | null = null;
	private pointers = new Map<number, ZoomPoint>();
	private pinchGesture: {
		pointerIds: [number, number];
		initialDistance: number;
		initialZoom: number;
		focal: ZoomPoint;
	} | null = null;

	private zoomPercent = $derived(Math.round(this.zoom * 100));
	zoomLabel = $derived(this.zoom > 0 && this.zoom < 0.01 ? '<1%' : `${this.zoomPercent}%`);
	stageWidth = $derived(this.contentSize.width * this.zoom);
	stageHeight = $derived(this.contentSize.height * this.zoom);
	canvasWidth = $derived(Math.max(this.viewportSize.width, this.stageWidth + VIEWPORT_PADDING * 2));
	canvasHeight = $derived(Math.max(this.viewportSize.height, this.stageHeight + VIEWPORT_PADDING * 2));
	stageLeft = $derived((this.canvasWidth - this.stageWidth) / 2);
	stageTop = $derived((this.canvasHeight - this.stageHeight) / 2);
	canPan = $derived(this.canvasWidth > this.viewportSize.width || this.canvasHeight > this.viewportSize.height);

	private readContentSize = (): ZoomSize => {
		const image = this.stageElement?.querySelector<HTMLImageElement>(':scope > img');
		if (image) return { width: image.naturalWidth || 1, height: image.naturalHeight || 1 };
		const renderedSvg = this.stageElement?.querySelector('svg');
		const viewBox = renderedSvg
			?.getAttribute('viewBox')
			?.trim()
			.split(/[\s,]+/)
			.map(Number);
		if (viewBox?.length === 4 && viewBox[2] > 0 && viewBox[3] > 0) {
			return { width: viewBox[2], height: viewBox[3] };
		}
		const rect = renderedSvg?.getBoundingClientRect();
		return {
			width: Math.max(1, rect?.width ?? 1),
			height: Math.max(1, rect?.height ?? 1),
		};
	};

	private updateGeometry = () => {
		if (!this.viewportElement) return;
		this.viewportSize = {
			width: Math.max(1, this.viewportElement.clientWidth),
			height: Math.max(1, this.viewportElement.clientHeight),
		};
		this.contentSize = this.readContentSize();
	};

	refreshGeometry = () => {
		this.syncGeometry(this.viewMode === 'fit');
	};

	private syncGeometry = (shouldFit: boolean) => {
		if (shouldFit) {
			this.fitToWindow();
			return;
		}
		const anchor = this.pendingZoomAnchor ?? this.captureCurrentAnchor();
		this.updateGeometry();
		this.scheduleAnchorRestore(anchor);
	};

	private captureCurrentAnchor = (client?: ZoomPoint): ZoomAnchor | null => {
		if (!this.viewportElement || !this.stageElement) return null;
		return captureZoomAnchor(
			this.viewportElement.getBoundingClientRect(),
			this.stageElement.getBoundingClientRect(),
			client,
		);
	};

	private restoreScheduledAnchor = () => {
		if (this.zoomFrame !== null) cancelAnimationFrame(this.zoomFrame);
		this.zoomFrame = null;
		const anchor = this.pendingZoomAnchor;
		this.pendingZoomAnchor = null;
		if (!anchor || !this.viewportElement || !this.stageElement) return;
		restoreZoomAnchor(this.viewportElement, this.stageElement.getBoundingClientRect(), anchor);
	};

	private cancelAnchorRestore = () => {
		if (this.zoomFrame !== null) cancelAnimationFrame(this.zoomFrame);
		this.zoomFrame = null;
		this.pendingZoomAnchor = null;
	};

	private scheduleAnchorRestore = (anchor: ZoomAnchor | null) => {
		if (!anchor) return;
		if (!this.pendingZoomAnchor && this.zoomFrame !== null) this.cancelAnchorRestore();
		this.pendingZoomAnchor = this.pendingZoomAnchor
			? { client: anchor.client, focal: this.pendingZoomAnchor.focal }
			: anchor;
		if (this.zoomFrame !== null) return;
		this.zoomFrame = requestAnimationFrame(() => {
			this.zoomFrame = null;
			const scheduledAnchor = this.pendingZoomAnchor;
			this.pendingZoomAnchor = null;
			if (!scheduledAnchor || !this.viewportElement || !this.stageElement) return;
			restoreZoomAnchor(this.viewportElement, this.stageElement.getBoundingClientRect(), scheduledAnchor);
		});
	};

	private setZoom = (nextZoom: number, client?: ZoomPoint) => {
		const clampedZoom = clampZoomScale(nextZoom, this.gestureZoomMin, ZOOM_MAX);
		if (clampedZoom === this.zoom) return;
		const anchor = this.captureCurrentAnchor(client);
		this.viewMode = 'manual';
		this.zoom = clampedZoom;
		this.scheduleAnchorRestore(anchor);
	};

	zoomIn = () => {
		this.setZoom(this.zoom + ZOOM_STEP);
	};

	zoomOut = () => {
		this.setZoom(this.zoom - ZOOM_STEP);
	};

	fitToWindow = () => {
		this.updateGeometry();
		this.viewMode = 'fit';
		this.zoom = calculateFitScale({
			viewport: this.viewportSize,
			content: this.contentSize,
			padding: VIEWPORT_PADDING,
			minScale: FIT_ZOOM_MIN,
			maxScale: ZOOM_MAX,
		});
		this.gestureZoomMin = Math.min(ZOOM_MIN, this.zoom);
		this.cancelAnchorRestore();
		this.zoomFrame = requestAnimationFrame(() => {
			this.zoomFrame = null;
			if (!this.viewportElement) return;
			this.viewportElement.scrollTo({
				left: Math.max(0, (this.viewportElement.scrollWidth - this.viewportElement.clientWidth) / 2),
				top: Math.max(0, (this.viewportElement.scrollHeight - this.viewportElement.clientHeight) / 2),
			});
		});
	};

	handleOpenChange = (nextOpen: boolean) => {
		if (!nextOpen) {
			this.cancelAnchorRestore();
			this.viewMode = 'fit';
			this.zoom = 1;
			this.gestureZoomMin = ZOOM_MIN;
			this.clearPointers();
		}
		this.options().onOpenChange(nextOpen);
	};

	handleKeydown = (event: KeyboardEvent) => {
		if (event.key === '+' || event.key === '=') {
			event.preventDefault();
			this.zoomIn();
		} else if (event.key === '-') {
			event.preventDefault();
			this.zoomOut();
		} else if (event.key === '0') {
			event.preventDefault();
			this.fitToWindow();
		}
	};

	handleWheel = (event: WheelEvent) => {
		if (!event.ctrlKey && !event.metaKey) return;
		event.preventDefault();
		this.setZoom(this.zoom * Math.exp(-event.deltaY * 0.002), {
			x: event.clientX,
			y: event.clientY,
		});
	};

	handlePointerDown = (event: PointerEvent) => {
		if (!this.viewportElement || (event.pointerType === 'mouse' && event.button !== 0)) return;
		const targetsLink = event
			.composedPath()
			.some((target) => target instanceof Element && target.localName === 'a');
		if (targetsLink) return;
		if (this.pointers.size === 0 && this.pendingZoomAnchor) this.restoreScheduledAnchor();
		this.pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
		this.viewportElement.setPointerCapture(event.pointerId);
		if (this.pointers.size === 2) {
			this.startPinch();
			return;
		}
		if (this.pointers.size > 2) return;
		this.startPan(event.pointerId, { x: event.clientX, y: event.clientY });
	};

	private startPan = (pointerId: number, point: ZoomPoint) => {
		this.panPointerId = pointerId;
		this.dragging = this.canPan;
		this.dragOriginX = point.x;
		this.dragOriginY = point.y;
		this.scrollOriginLeft = this.viewportElement?.scrollLeft ?? 0;
		this.scrollOriginTop = this.viewportElement?.scrollTop ?? 0;
	};

	private startPinch = () => {
		const pointerIds = [...this.pointers.keys()].slice(0, 2) as [number, number];
		const first = this.pointers.get(pointerIds[0]);
		const second = this.pointers.get(pointerIds[1]);
		if (!first || !second) return;
		const anchor = this.captureCurrentAnchor(midpoint(first, second));
		if (!anchor) return;
		this.pinchGesture = {
			pointerIds,
			initialDistance: Math.max(1, distance(first, second)),
			initialZoom: this.zoom,
			focal: anchor.focal,
		};
		this.panPointerId = null;
		this.dragging = false;
		this.pinching = true;
	};

	handlePointerMove = (event: PointerEvent) => {
		if (!this.pointers.has(event.pointerId) || !this.viewportElement) return;
		this.pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
		if (this.pinchGesture) {
			const first = this.pointers.get(this.pinchGesture.pointerIds[0]);
			const second = this.pointers.get(this.pinchGesture.pointerIds[1]);
			if (!first || !second) return;
			this.viewMode = 'manual';
			this.zoom = clampZoomScale(
				this.pinchGesture.initialZoom * (distance(first, second) / this.pinchGesture.initialDistance),
				this.gestureZoomMin,
				ZOOM_MAX,
			);
			this.scheduleAnchorRestore({
				client: midpoint(first, second),
				focal: this.pinchGesture.focal,
			});
			return;
		}
		if (this.panPointerId !== event.pointerId || !this.dragging) return;
		this.viewportElement.scrollLeft = this.scrollOriginLeft - (event.clientX - this.dragOriginX);
		this.viewportElement.scrollTop = this.scrollOriginTop - (event.clientY - this.dragOriginY);
	};

	private removePointer = (pointerId: number, releaseCapture: boolean) => {
		if (!this.pointers.has(pointerId)) return;
		this.pointers.delete(pointerId);
		if (releaseCapture && this.viewportElement?.hasPointerCapture(pointerId)) {
			this.viewportElement.releasePointerCapture(pointerId);
		}
		if (this.pinchGesture?.pointerIds.includes(pointerId)) {
			this.pinchGesture = null;
			this.pinching = false;
			if (this.pointers.size >= 2) {
				this.restoreScheduledAnchor();
				this.startPinch();
				return;
			}
			const remaining = this.pointers.entries().next().value as [number, ZoomPoint] | undefined;
			if (remaining) {
				this.restoreScheduledAnchor();
				this.startPan(remaining[0], remaining[1]);
			} else this.panPointerId = null;
		} else if (this.panPointerId === pointerId) {
			this.panPointerId = null;
			this.dragging = false;
		}
	};

	stopDragging = (event: PointerEvent) => {
		this.removePointer(event.pointerId, true);
	};

	handleLostPointerCapture = (event: PointerEvent) => {
		this.removePointer(event.pointerId, false);
	};

	private clearPointers = () => {
		const ownedPointerIds = [...this.pointers.keys()];
		this.pointers.clear();
		this.panPointerId = null;
		this.pinchGesture = null;
		this.dragging = false;
		this.pinching = false;
		for (const pointerId of ownedPointerIds) {
			if (this.viewportElement?.hasPointerCapture(pointerId)) {
				this.viewportElement.releasePointerCapture(pointerId);
			}
		}
	};
	canZoomIn = $derived(this.zoom < ZOOM_MAX);
	canZoomOut = $derived(this.zoom > this.gestureZoomMin);

	constructor(private readonly options: () => ZoomViewerOptions) {
		$effect(() => {
			if (!this.options().open || !this.viewportElement || !this.stageElement) return;
			void this.options().revision;
			const nextSource = this.options().source;
			if (this.displayedSource !== nextSource) {
				this.viewMode = 'fit';
				this.displayedSource = nextSource;
			}
			const viewport = this.viewportElement;
			const image = this.stageElement.querySelector<HTMLImageElement>(':scope > img');
			const cached = image?.complete && image.naturalWidth > 0;
			if (cached) untrack(this.refreshGeometry);
			let resizeFrame: number | null = null;
			const observer = new ResizeObserver(() => {
				if (resizeFrame !== null) return;
				resizeFrame = requestAnimationFrame(() => {
					resizeFrame = null;
					this.refreshGeometry();
				});
			});
			observer.observe(viewport);
			const frame = cached ? null : requestAnimationFrame(this.refreshGeometry);
			return () => {
				observer.disconnect();
				if (frame !== null) cancelAnimationFrame(frame);
				if (resizeFrame !== null) cancelAnimationFrame(resizeFrame);
				this.cancelAnchorRestore();
				this.clearPointers();
			};
		});
	}
}
