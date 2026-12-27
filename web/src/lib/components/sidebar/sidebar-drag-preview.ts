import type { ChatListDock } from '$lib/layout/desktop-layout.js';
import type { ElementEventPayloadMap } from '@atlaskit/pragmatic-drag-and-drop/adapter/element-adapter';
import { pointerOutsideOfPreview } from '@atlaskit/pragmatic-drag-and-drop/utils/pointer-outside-of-preview';
import { setCustomNativeDragPreview } from '@atlaskit/pragmatic-drag-and-drop/utils/set-custom-native-drag-preview';

const PREVIEW_GAP_X = '12px';
const PREVIEW_GAP_Y = '8px';
const PREVIEW_CLASS =
	'max-w-[240px] truncate rounded-md border border-border bg-card px-2.5 py-1.5 text-sm font-medium text-foreground [unicode-bidi:plaintext]';

export interface SidebarNativeDragPreviewOptions {
	readonly nativeSetDragImage: ElementEventPayloadMap['onGenerateDragPreview']['nativeSetDragImage'];
	readonly title: string;
	readonly dockSide: ChatListDock;
}

export function attachSidebarNativeDragPreview(options: SidebarNativeDragPreviewOptions): void {
	const outsidePointer = pointerOutsideOfPreview({ x: PREVIEW_GAP_X, y: PREVIEW_GAP_Y });
	setCustomNativeDragPreview({
		nativeSetDragImage: options.nativeSetDragImage,
		render: ({ container }) => {
			const preview = document.createElement('div');
			preview.className = PREVIEW_CLASS;
			preview.textContent = options.title;
			container.append(preview);
		},
		getOffset: ({ container }) => {
			container.dir = options.dockSide === 'right' ? 'rtl' : 'ltr';
			return outsidePointer({ container });
		},
	});
}
