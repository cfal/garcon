import type { Plugin } from 'vite';

// unkernel's web entry resolves its kernel and guest GL and Vulkan renderers next to
// itself. The controller serves the kernel per Linux VM session and the surface boots
// without guest GL or Vulkan, so those files stay out of the build: Vite skips a
// `new URL()` marked @vite-ignore, and the URLs it leaves are never fetched.
const UNBUNDLED_ASSET =
	/new URL\((?=\s*"\.\/(?:unkernel\.wasm|virgl\.mjs|virgl\.wasm|kwvk-naga\.wasm)")/g;

export function unkernelUnbundledAssets(): Plugin {
	return {
		name: 'garcon:unkernel-unbundled-assets',
		enforce: 'pre',
		transform: {
			filter: { id: /\/node_modules\/unkernel\/dist\/web\.mjs(?:\?|$)/ },
			handler(code) {
				const next = code.replace(UNBUNDLED_ASSET, 'new URL(/* @vite-ignore */ ');
				return next === code ? null : { code: next, map: null };
			},
		},
	};
}
