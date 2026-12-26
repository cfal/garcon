import type { VirtualListController } from '$lib/virt/virtual-list-controller.svelte.js';
import type { VirtualMutationAnchor } from '$lib/virt/virtual-list-types.js';

export function currentAnchor(
	virtual: Pick<VirtualListController, 'viewportPosition' | 'snapshot'>,
): VirtualMutationAnchor {
	const position = virtual.viewportPosition;
	const item = position
		? virtual.snapshot.positions.itemAtOffset(position.paintedOffset)
		: undefined;
	return item ? { kind: 'item', key: item.key } : { kind: 'none' };
}
