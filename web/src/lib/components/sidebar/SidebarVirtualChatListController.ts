import type { Attachment } from 'svelte/attachments';
import type { ChatItemLayout } from '$lib/layout/chat-item-layout.js';
import { VirtualListController } from '$lib/virt/virtual-list-controller.svelte.js';
import {
	indexesInRange,
	virtualItems as selectVirtualItems,
	type VirtualIndexScrollResult,
	type VirtualItem,
	type VirtualListSnapshot,
} from '$lib/virt/virtual-list-types.js';
import {
	DEFAULT_CHAT_ROW_OVERSCAN,
	estimateSidebarVirtualRowSize,
	type SidebarVirtualRow,
} from '../../sidebar/display/sidebar-virtual-chat-list.js';

interface SidebarVirtualGeometryUpdate {
	readonly rows: readonly SidebarVirtualRow[];
	readonly chatItemLayout: ChatItemLayout;
	readonly showProjectPath: boolean;
	readonly chatFontScale: number;
	readonly uiScale?: number;
	readonly densityScale?: number;
	readonly preserveScrollOffset: boolean;
}

export class SidebarVirtualChatListController {
	readonly viewport: Attachment<HTMLElement>;
	readonly sizer: Attachment<HTMLElement>;

	#virt: VirtualListController;
	#lastEstimatedLayout: ChatItemLayout | undefined;

	#lastShowProjectPath = false;
	#lastChatFontScale = 1;
	#lastUiScale = 1;
	#lastDensityScale = 1;
	#source: { keys: string[]; estimates: number[] } | undefined;

	constructor() {
		this.#virt = new VirtualListController({
			initialViewportSize: 640,
			overscan: DEFAULT_CHAT_ROW_OVERSCAN,
			get measurementAnchor() {
				return 'geometric' as const;
			},
		});
		this.viewport = this.#virt.viewport;
		this.sizer = this.#virt.sizer;
	}

	get snapshot(): VirtualListSnapshot {
		return this.#virt.snapshot;
	}

	update(input: SidebarVirtualGeometryUpdate): void {
		const uiScale = input.uiScale ?? 1;
		const densityScale = input.densityScale ?? 1;
		const sizingOptionsChanged =
			this.#lastEstimatedLayout !== undefined &&
			(this.#lastEstimatedLayout !== input.chatItemLayout ||
				this.#lastShowProjectPath !== input.showProjectPath ||
				this.#lastChatFontScale !== input.chatFontScale ||
				this.#lastUiScale !== uiScale ||
				this.#lastDensityScale !== densityScale);
		const source = this.#source;
		if (
			!sizingOptionsChanged &&
			source?.keys.length === input.rows.length &&
			input.rows.every(
				(row, i) =>
					row.key === source.keys[i] && this.#estimateRow(row, input) === source.estimates[i],
			)
		)
			return;
		this.#lastEstimatedLayout = input.chatItemLayout;
		this.#lastShowProjectPath = input.showProjectPath;
		this.#lastChatFontScale = input.chatFontScale;
		this.#lastUiScale = uiScale;
		this.#lastDensityScale = densityScale;
		const nextSource = {
			keys: input.rows.map((row) => row.key),
			estimates: input.rows.map((row) => this.#estimateRow(row, input)),
		};
		const nextKeys = new Set(nextSource.keys);
		const needsAnchor = sizingOptionsChanged || !input.preserveScrollOffset;
		const anchor = needsAnchor ? this.#anchor(nextKeys) : null;
		const normalizedAnchor = sizingOptionsChanged ? anchor : null;
		const result = this.#virt.apply({
			kind: 'update',
			...nextSource,
			anchor:
				normalizedAnchor || input.preserveScrollOffset
					? { kind: 'none' }
					: anchor
						? { kind: 'item', key: anchor.key }
						: { kind: 'none' },
		});
		if (result.kind === 'rejected') {
			console.error(`Sidebar virtualization rejected source geometry: ${result.reason}`);
			return;
		}
		this.#source = nextSource;
		if (!normalizedAnchor) return;
		const anchorIndex = nextSource.keys.indexOf(normalizedAnchor.key);
		if (anchorIndex < 0) return;
		const nextSize = nextSource.estimates[anchorIndex];
		const normalizedOffset = Math.round(
			(normalizedAnchor.offset / normalizedAnchor.size) * nextSize,
		);
		this.#virt.scrollToAnchor(normalizedAnchor.key, -normalizedOffset);
	}

	items(
		snapshot: VirtualListSnapshot,
		rows: readonly SidebarVirtualRow[],
		pinnedIndex = -1,
	): readonly VirtualItem[] {
		const indexes = indexesInRange(snapshot.overscanRange);
		if (!indexes.length) {
			const count = Math.min(rows.length, Math.max(24, DEFAULT_CHAT_ROW_OVERSCAN * 2 + 8));
			for (let index = 0; index < count; index++) indexes.push(index);
		}
		if (pinnedIndex >= 0 && pinnedIndex < rows.length) indexes.push(pinnedIndex);
		return selectVirtualItems(snapshot, indexes);
	}

	scrollBy(delta: number): void {
		this.#virt.scrollBy(delta);
	}

	scrollToIndex(index: number): VirtualIndexScrollResult {
		return this.#virt.scrollToIndex(index, { align: 'center' });
	}

	destroy(): void {
		this.#source = undefined;
		this.#virt.destroy();
	}

	#estimateRow(row: SidebarVirtualRow, input: SidebarVirtualGeometryUpdate): number {
		return estimateSidebarVirtualRowSize(
			row,
			input.chatItemLayout,
			input.showProjectPath,
			input.chatFontScale,
			input.uiScale ?? 1,
			input.densityScale ?? 1,
		);
	}

	#anchor(nextKeys: ReadonlySet<string>) {
		const position = this.#virt.viewportPosition;
		if (!position) return null;
		const positions = this.#virt.snapshot.positions;
		const item = positions.itemAtOffset(position.paintedOffset);
		if (!item) return null;
		let anchor = item;
		if (!nextKeys.has(item.key)) {
			const siblingKey = this.#survivingSibling(item.key, nextKeys);
			const siblingIndex = siblingKey ? this.#source?.keys.indexOf(siblingKey) : undefined;
			const sibling =
				siblingIndex === undefined || siblingIndex < 0 ? undefined : positions.itemAt(siblingIndex);
			if (!sibling) return null;
			anchor = sibling;
		}
		return { key: anchor.key, offset: position.paintedOffset - anchor.start, size: anchor.size };
	}

	#survivingSibling(anchorKey: string, nextKeys: ReadonlySet<string>): string | null {
		const keys = this.#source?.keys;
		const index = keys?.indexOf(anchorKey) ?? -1;
		if (!keys || index < 0) return null;
		for (let next = index + 1; next < keys.length; next += 1) {
			if (nextKeys.has(keys[next])) return keys[next];
		}
		for (let previous = index - 1; previous >= 0; previous -= 1) {
			if (nextKeys.has(keys[previous])) return keys[previous];
		}
		return null;
	}
}
