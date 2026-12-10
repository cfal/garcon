import { lazyRenderer } from '$lib/utils/lazy-renderer.js';

export const loadComposerMarkdownEditor = lazyRenderer(
	() => import('./ComposerMarkdownEditor.svelte'),
);
