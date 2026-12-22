import type { PinnedInsertPosition } from '$shared/settings';
import { sidebarEntries } from './sidebar-workflow-rows';

type SidebarOrderEntriesInput = [
	...Parameters<typeof sidebarEntries>,
	pinnedInsertPosition?: PinnedInsertPosition,
];

export function deriveSidebarEntries(read: () => SidebarOrderEntriesInput) {
	const entries = $derived.by(() => {
		const [chats, runs, sidebarOrder, query, matches, pinnedInsertPosition = 'top'] = read();
		return {
			...sidebarEntries(chats, runs, sidebarOrder, query, matches),
			pinnedInsertPosition,
		};
	});
	return () => entries;
}
