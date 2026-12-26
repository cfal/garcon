import { clamp } from '$lib/utils/clamp';

const EDGE_MAX_PX = 52;
const MAX_SPEED_PX_PER_MS = 0.65;
const ARM_MOVEMENT_PX = 2;
const MAX_FRAME_MS = 64;

export interface SidebarDragAutoScrollOptions {
	readonly viewport: () => HTMLElement | null;
	readonly scrollBy: (delta: number) => void;
	readonly maxScrollTop: () => number;
}

interface PointerSample {
	readonly topDepth: number;
	readonly bottomDepth: number;
}

function contains(bounds: DOMRect, x: number, y: number): boolean {
	return x >= bounds.left && x <= bounds.right && y >= bounds.top && y <= bounds.bottom;
}

export class SidebarDragAutoScroller {
	#frame: number | null = null;
	#previousFrame: number | null = null;
	#sample: PointerSample | null = null;
	#startY: number | null = null;
	#carry = 0;
	#armedTop = false;
	#armedBottom = false;

	constructor(private readonly options: SidebarDragAutoScrollOptions) {}

	updatePointer(
		clientX: number,
		clientY: number,
		activeInViewport: boolean,
		bounds?: DOMRect,
	): void {
		const rect = activeInViewport
			? (bounds ?? this.options.viewport()?.getBoundingClientRect())
			: null;
		if (!rect || !contains(rect, clientX, clientY)) {
			this.stop();
			return;
		}
		const edge = Math.min(EDGE_MAX_PX, rect.height / 4);
		if (edge <= 0) {
			this.stop();
			return;
		}
		const previous = this.#sample;
		const sample: PointerSample = {
			topDepth: clamp((edge - (clientY - rect.top)) / edge, 0, 1),
			bottomDepth: clamp((edge - (rect.bottom - clientY)) / edge, 0, 1),
		};
		this.#startY ??= clientY;
		this.#armedTop ||=
			clientY <= this.#startY - ARM_MOVEMENT_PX ||
			(sample.topDepth > 0 && previous?.topDepth === 0);
		this.#armedBottom ||=
			clientY >= this.#startY + ARM_MOVEMENT_PX ||
			(sample.bottomDepth > 0 && previous?.bottomDepth === 0);
		const direction = Math.sign(this.#depth());
		this.#sample = sample;
		if (direction !== Math.sign(this.#depth())) this.stop();
		this.#schedule();
	}

	reset(): void {
		this.stop();
		this.#sample = null;
		this.#startY = null;
		this.#armedTop = false;
		this.#armedBottom = false;
	}

	stop(): void {
		this.#carry = 0;
		if (this.#frame !== null) cancelAnimationFrame(this.#frame);
		this.#frame = null;
		this.#previousFrame = null;
	}

	#schedule(): void {
		if (this.#frame !== null || this.#depth() === 0) return;
		this.#previousFrame ??= performance.now();
		this.#frame = requestAnimationFrame(this.#step);
	}

	#depth(): number {
		const sample = this.#sample;
		if (!sample) return 0;
		if (this.#armedTop && sample.topDepth > 0) return -sample.topDepth;
		if (this.#armedBottom && sample.bottomDepth > 0) return sample.bottomDepth;
		return 0;
	}

	#step = (now: number): void => {
		this.#frame = null;
		const elapsed =
			this.#previousFrame === null ? 0 : clamp(now - this.#previousFrame, 0, MAX_FRAME_MS);
		this.#previousFrame = now;
		const depth = this.#depth();
		const viewport = this.options.viewport();
		if (depth === 0 || !viewport) return this.stop();
		const max = this.options.maxScrollTop();
		const current = viewport.scrollTop;
		const remaining = depth > 0 ? max - current : current;
		if (remaining <= 0) return this.stop();
		this.#carry += Math.abs(depth) * MAX_SPEED_PX_PER_MS * elapsed;
		const whole = Math.trunc(this.#carry);
		if (whole > 0) {
			this.#carry -= whole;
			this.options.scrollBy(Math.sign(depth) * Math.min(remaining, whole));
		}
		if (this.#previousFrame !== null) this.#schedule();
	};
}
