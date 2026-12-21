import { sidebarEntries } from './sidebar-workflow-rows';

export function deriveSidebarEntries(read: () => Parameters<typeof sidebarEntries>) {
	const entries = $derived.by(() => {
		const [chats, snapshot, query, matches, pinnedInsertPosition = 'top'] = read();
		return {
			...sidebarEntries(chats, snapshot, query, matches, pinnedInsertPosition),
			pinnedInsertPosition,
		};
	});
	return () => entries;
}
