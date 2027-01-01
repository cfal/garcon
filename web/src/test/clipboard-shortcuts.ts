import type { ClipboardShortcutPorts } from '$lib/workspace/clipboard-shortcuts.js';

export const inertClipboardShortcutPorts = {
	readClipboardText: async () => '',
	requestNativePaste: () => false,
	onClipboardError: () => undefined,
} satisfies ClipboardShortcutPorts;
