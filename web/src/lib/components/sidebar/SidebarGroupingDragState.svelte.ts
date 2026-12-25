import { tick, untrack } from 'svelte';
import type { SidebarGroupingField } from '$lib/sidebar/display/sidebar-preferences';
import {
	clampGroupingOffset,
	groupingDropIndex,
	type GroupingRowBounds,
} from './sidebar-grouping-drop-index';

const DRAG_THRESHOLD_PX = 4;
const TOUCH_TAP_SLOP_PX = 10;
const SCROLL_EDGE_PX = 48;
const SCROLL_PX_PER_MS = 0.6;
const ROW_HEIGHT_TOLERANCE_PX = 0.5;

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
	startListTop: number;
	startX: number;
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
	#tracking = $derived(this.#drag !== null);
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
			const list = this.options.list;
			const container = list && scrollParent(list);
			const onScroll = () => {
				if (this.#drag) this.#follow(this.#drag);
			};
			container?.addEventListener('scroll', onScroll, { passive: true });
			let previous = performance.now();
			const step = (now: number) => {
				this.#scrollAtEdge(Math.max(0, now - previous));
				if (this.#drag) this.#follow(this.#drag);
				previous = now;
				frame = requestAnimationFrame(step);
			};
			let frame = requestAnimationFrame(step);
			return () => {
				container?.removeEventListener('scroll', onScroll);
				cancelAnimationFrame(frame);
			};
		});
	}

	get active(): boolean {
		return this.#active;
	}

	get tracking(): boolean {
		return this.#tracking;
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
		if (!list || index < 0 || this.#drag || event.button !== 0 || !event.isPrimary || event.ctrlKey)
			return;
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
			startListTop: listTop,
			startX: event.clientX,
			startY: event.clientY - listTop,
			pointerY: event.clientY,
			offset: 0,
			moved: false,
		};
	}

	move(event: PointerEvent): void {
		const drag = this.#drag;
		if (!drag || event.pointerId !== drag.pointerId) return;
		if (!drag.moved) {
			const slop = event.pointerType === 'touch' ? TOUCH_TAP_SLOP_PX : DRAG_THRESHOLD_PX;
			const listTop = this.options.list?.getBoundingClientRect().top ?? drag.startListTop;
			if (
				Math.abs(event.clientX - drag.startX) >= slop ||
				Math.abs(listTop - drag.startListTop) >= slop
			) {
				this.#suppressClick = true;
			}
			if (Math.abs(event.clientY - drag.pointerY) < slop) return;
		}
		this.#suppressClick = true;
		this.#follow({ ...drag, pointerY: event.clientY, moved: true });
	}

	drop(event: PointerEvent): void {
		const drag = this.#drag;
		if (!drag || event.pointerId !== drag.pointerId) return;
		this.move(event);
		const current = this.#drag;
		if (!current) return;
		const target = this.#target;
		this.#drag = null;
		if (
			current.moved &&
			sameFields(current.fields, this.options.fields) &&
			target !== current.index
		) {
			this.options.onReorder(current.field, target);
		} else if (current.moved) {
			this.#restoreHandleVisibility(current.handle);
		}
	}

	interrupt(event: PointerEvent): void {
		if (event.pointerId === this.#drag?.pointerId) this.cancel();
	}

	cancel(): void {
		const drag = this.#drag;
		if (!drag) return;
		const { handle, pointerId } = drag;
		this.#drag = null;
		this.#suppressClick = true;
		if (handle.hasPointerCapture?.(pointerId)) {
			handle.releasePointerCapture(pointerId);
		}
		this.#restoreHandleVisibility(handle);
	}

	#restoreHandleVisibility(handle: HTMLElement): void {
		void tick().then(() => {
			if (handle.isConnected && document.activeElement === handle) {
				handle.scrollIntoView({ block: 'nearest' });
			}
		});
	}

	consumeSuppressedClick(): boolean {
		const suppressed = this.#suppressClick;
		this.#suppressClick = false;
		return suppressed;
	}

	#follow(drag: GroupingDrag): void {
		const list = this.options.list;
		if (!list || !list.isConnected) {
			this.cancel();
			return;
		}
		const rect = list.getBoundingClientRect();
		if ((rect.width === 0 && rect.height === 0) || list.children.length !== drag.rows.length) {
			this.cancel();
			return;
		}
		for (let i = 0; i < drag.rows.length; i += 1) {
			const currentHeight = list.children[i]!.getBoundingClientRect().height;
			if (Math.abs(currentHeight - drag.rows[i]!.height) > ROW_HEIGHT_TOLERANCE_PX) {
				this.cancel();
				return;
			}
		}
		const y = drag.pointerY - rect.top;
		const offset = clampGroupingOffset(drag.rows, drag.index, y - drag.startY);
		if (drag === this.#drag && offset === drag.offset) return;
		this.#drag = { ...drag, offset };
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
		container.scrollTop += above > below ? -distance : distance;
	}
}
