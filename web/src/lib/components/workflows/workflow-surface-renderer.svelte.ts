import { untrack } from 'svelte';
import { CompositeRendererProvider } from '$lib/workspace/composite-renderer-provider.js';
import { getSurfaceFrameBridge } from '$lib/workspace/surface-frame-context.js';

export function createWorkflowRenderer(isVisible: () => boolean): CompositeRendererProvider {
	const frame = getSurfaceFrameBridge();
	const host = new CompositeRendererProvider();

	$effect(() => untrack(() => frame.provideRenderer(host)));
	$effect(() => {
		const visible = isVisible();
		untrack(() => {
			if (!visible) frame.deactivate();
			else if (!frame.active) void frame.activate(false).catch(() => undefined);
		});
	});

	return host;
}
