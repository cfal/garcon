import type { WorkspaceLayoutSnapshot } from './surface-types.js';
import { mapWindows } from './window-tree.js';

type MapId = (id: string) => string;

export function replaceSurfaceId(previous: string, next: string): MapId {
	return (id) => (id === previous ? next : id);
}

export function mapSurfaceReferences(
	snapshot: WorkspaceLayoutSnapshot,
	mobileId: MapId,
	tabId?: MapId,
): WorkspaceLayoutSnapshot {
	let changed = false;
	const root =
		tabId &&
		mapWindows(snapshot.desktopRoot, (node) => {
			const { tabs } = node;
			if (!tabs.order.some((id) => tabId(id) !== id)) return node;
			changed = true;
			return {
				...node,
				tabs: {
					order: tabs.order.map(tabId),
					activeId: tabId(tabs.activeId),
					mru: tabs.mru.map(tabId),
				},
			};
		});
	return {
		...snapshot,
		desktopRoot: changed && root ? root : snapshot.desktopRoot,
		mobileActiveSurfaceId: mobileId(snapshot.mobileActiveSurfaceId),
		mobileReturnStack: snapshot.mobileReturnStack.map((target) => ({
			...target,
			invokerSurfaceId: mobileId(target.invokerSurfaceId),
		})),
	};
}
