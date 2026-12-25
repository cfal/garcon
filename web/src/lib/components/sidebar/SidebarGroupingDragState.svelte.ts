import { untrack } from 'svelte';
import type { SidebarGroupingField } from '$lib/sidebar/display/sidebar-preferences';
import {
	clampGroupingOffset,
	groupingDropIndex,
	type GroupingRowBounds,
} from './sidebar-grouping-drop-index';

const DRAG_THRESHOLD_PX = 4;
const SCROLL_EDGE_PX = 48;
const SCROLL_PX_PER_MS = 0.6;

interface GroupingDragOptions {
	readonly fields: readonly SidebarGroupingField[];
	readonly list: HTMLElement | null;
	onReorder: (field: SidebarGroupingField, to: number) => void;
}

interface GroupingDrag {
	pointerId: number;
	handle: HTMLElement;
	fields: readonly SidebarGroupingField[];
	field: SidebarGroupingField;
	index: number;
	rows: GroupingRowBounds[];
	startY: number;
	pointerY: number;
	offset: number;
	moved: boolean;
}

function sameFields(
	left: readonly SidebarGroupingField[],
	right: readonly SidebarGroupingField[],
): boolean {
	return left.length === right.length && left.every((field, index) => field === right[index]);
}

function scrollParent(element: HTMLElement): HTMLElement | null {
	for (let parent = element.parentElement; parent; parent = parent.parentElement) {
		const { overflowY } = getComputedStyle(parent);
		if (
			(overflowY === 'auto' || overflowY === 'scroll') &&
			parent.scrollHeight > parent.clientHeight
		) {
			return parent;
		}
	}
	return null;
}

export class SidebarGroupingDragState {
	#drag = $state.raw<GroupingDrag | null>(null);
	#active = $derived(this.#drag?.moved ?? false);
	#target = $derived(
		this.#drag ? groupingDropIndex(this.#drag.rows, this.#drag.index, this.#drag.offset) : -1,
	);
	#suppressClick = false;

	constructor(private readonly options: GroupingDragOptions) {
		$effect.pre(() => {
			const fields = options.fields;
			untrack(() => {
				if (this.#drag && !sameFields(this.#drag.fields, fields)) this.cancel();
			});
		});
		$effect(() => () => this.cancel());
		$effect(() => {
			if (!this.#active) return;
			let previous = performance.now();
			const step = (now: number) => {
				this.#scrollAtEdge(Math.max(0, now - previous));
				previous = now;
				frame = requestAnimationFrame(step);
			};
			let frame = requestAnimationFrame(step);
			return () => cancelAnimationFrame(frame);
		});
	}

	get active(): boolean {
		return this.#active;
	}

	isDragging(field: SidebarGroupingField): boolean {
		return this.#active && this.#drag?.field === field;
	}

	offset(index: number): number {
		const drag = this.#drag;
		if (!drag || !this.#active) return 0;
		if (index === drag.index) return drag.offset;
		const height = drag.rows[drag.index].height;
		if (index > drag.index && index <= this.#target) return -height;
		if (index < drag.index && index >= this.#target) return height;
		return 0;
	}

	start(event: PointerEvent & { currentTarget: HTMLElement }, field: SidebarGroupingField): void {
		const { fields, list } = this.options;
		const index = fields.indexOf(field);
		if (!list || index < 0 || this.#drag || event.button !== 0 || !event.isPrimary) return;
		const handle = event.currentTarget;
		const listTop = list.getBoundingClientRect().top;
		const rows = Array.from(list.children, (row) => {
			const bounds = row.getBoundingClientRect();
			return { top: bounds.top - listTop, height: bounds.height };
		});
		if (rows.length !== fields.length) return;
		event.preventDefault();
		this.#suppressClick = false;
		if (typeof handle.setPointerCapture === 'function') {
			try {
				handle.setPointerCapture(event.pointerId);
			} catch {
				return;
			}
		}
		handle.focus({ preventScroll: true });
		this.#drag = {
			pointerId: event.pointerId,
			handle,
			fields: [...fields],
			field,
			index,
			rows,
			startY: event.clientY - listTop,
			pointerY: event.clientY,
			offset: 0,
			moved: false,
		};
	}

	move(event: PointerEvent): void {
		const drag = this.#drag;
		if (!drag || event.pointerId !== drag.pointerId) return;
		if (!drag.moved && Math.abs(event.clientY - drag.pointerY) < DRAG_THRESHOLD_PX) return;
		this.#suppressClick = true;
		this.#follow({ ...drag, pointerY: event.clientY, moved: true });
	}

	drop(event: PointerEvent): void {
		const drag = this.#drag;
		if (!drag || event.pointerId !== drag.pointerId) return;
		const target = this.#target;
		this.#drag = null;
		if (drag.moved && sameFields(drag.fields, this.options.fields) && target !== drag.index) {
			this.options.onReorder(drag.field, target);
		}
	}

	interrupt(event: PointerEvent): void {
		if (event.pointerId === this.#drag?.pointerId) this.cancel();
	}

	cancel(): void {
		const drag = this.#drag;
		if (!drag) return;
		this.#drag = null;
		if (drag.handle.hasPointerCapture?.(drag.pointerId)) {
			drag.handle.releasePointerCapture(drag.pointerId);
		}
	}

	consumeSuppressedClick(): boolean {
		const suppressed = this.#suppressClick;
		this.#suppressClick = false;
		return suppressed;
	}

	#follow(drag: GroupingDrag): void {
		const list = this.options.list;
		if (!list) return;
		const y = drag.pointerY - list.getBoundingClientRect().top;
		this.#drag = { ...drag, offset: clampGroupingOffset(drag.rows, drag.index, y - drag.startY) };
	}

	#scrollAtEdge(elapsed: number): void {
		const drag = this.#drag;
		const list = this.options.list;
		const container = list && scrollParent(list);
		if (!drag || !container) return;
		const viewport = container.getBoundingClientRect();
		const bounds = list.getBoundingClientRect();
		const edge = Math.min(SCROLL_EDGE_PX, viewport.height / 4);
		if (edge <= 0) return;
		const above = viewport.top + edge - drag.pointerY;
		const below = drag.pointerY - viewport.bottom + edge;
		const depth = Math.min(1, Math.max(above, below) / edge);
		if (depth <= 0) return;
		const hidden = above > below ? viewport.top - bounds.top : bounds.bottom - viewport.bottom;
		const distance = Math.min(hidden, Math.max(1, depth * SCROLL_PX_PER_MS * elapsed));
		if (distance <= 0) return;
		const previousScrollTop = container.scrollTop;
		container.scrollTop += above > below ? -distance : distance;
		if (container.scrollTop !== previousScrollTop) this.#follow(drag);
	}
}
