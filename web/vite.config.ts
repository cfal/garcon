import { paraglideVitePlugin } from '@inlang/paraglide-js';
import { sveltekit } from '@sveltejs/kit/vite';
import adapter from '@sveltejs/adapter-static';
import tailwindcss from '@tailwindcss/vite';
import { defineConfig } from 'vite';
import path from 'node:path';
import { CODEMIRROR_PACKAGES } from './codemirror-packages.ts';
import { codeMirrorLanguageChunk } from './codemirror-chunks.ts';
import { unkernelUnbundledAssets } from './unkernel-assets.ts';

export default defineConfig({
	worker: { format: 'es' },
	plugins: [
		unkernelUnbundledAssets(),
		tailwindcss(),
		sveltekit({
			compilerOptions: { runes: true },
			adapter: adapter({ fallback: 'index.html' }),
			prerender: { entries: [] },
			version: { pollInterval: 0 },
		}),
		paraglideVitePlugin({
			project: './project.inlang',
			outdir: './src/lib/paraglide',
			// A single locale keeps production output compact while avoiding one module per message in dev.
			outputStructure: 'locale-modules',
		}),
	],
	resolve: {
		alias: {
			$lib: path.resolve(import.meta.dirname, 'src/lib'),
			$shared: path.resolve(import.meta.dirname, '../contract'),
		},
		// CodeMirror extensions rely on instanceof checks from @codemirror/state.
		dedupe: [...CODEMIRROR_PACKAGES],
	},
	optimizeDeps: {
		include: [...CODEMIRROR_PACKAGES],
		// Pre-bundling would move these entries away from the wasm files they load next to themselves.
		exclude: ['unkernel', 'wland'],
	},
	environments: {
		client: { build: { sourcemap: false } },
		serviceWorker: { build: { sourcemap: false } },
	},
	build: {
		// Vite's CSS URL transform reads the global flag even when Kit enables maps only for SSR.
		sourcemap: true,
		rollupOptions: {
			output: {
				codeSplitting: {
					groups: [
						{
							name: 'vite-runtime',
							test: (id) => id.includes('vite/preload-helper') || id.includes('vite/modulepreload-polyfill'),
							// Shared import helpers must not pull optional vendor runtimes into bootstrap.
							priority: 30,
						},
						{
							name: 'vendor-svelte',
							test: (id) => id.includes('/node_modules/svelte/'),
							// Reserves the shared runtime before lazy vendors collect their dependencies.
							priority: 20,
						},
						{
							name: 'shared-icons',
							test: /\/node_modules\/@lucide\/svelte\/.*\/icons\//,
							minShareCount: 2,
						},
						{
							name: 'shared-utilities',
							test: /\/src\/lib\/utils\//,
							minShareCount: 2,
						},
						{
							name: 'vendor-canvas',
							test: (id) => id.includes('@xyflow/') || id.includes('@svelte-put/shortcut'),
							priority: 10,
						},
						{
							name: 'vendor-codemirror-core',
							test: (id) =>
								id.includes('@codemirror/language/') ||
								id.includes('@codemirror/state/') ||
								id.includes('@lezer/highlight/') ||
								id.includes('@lezer/common/') ||
								id.includes('@lezer/lr/'),
							// Metadata needs the shared runtime, not the language packs that import it.
							priority: 15,
						},
						{
							debugName: 'vendor-by-package',
							name(id) {
								if (!id.includes('/node_modules/')) return;
								if (id.includes('/node_modules/fuse.js/')) return 'vendor-fuse';
								if (id.includes('@xterm/')) return 'vendor-xterm';
								if (id.includes('/node_modules/unkernel/')) return 'vendor-unkernel';
								if (id.includes('/node_modules/wland/')) return 'vendor-wland';
								if (id.includes('@tiptap/') || id.includes('prosemirror-'))
									return 'vendor-markdown-editor';
								if (id.includes('node_modules/katex')) return 'vendor-katex';
								if (id.includes('@replit/codemirror-vim')) return 'vendor-codemirror-vim';

								const languageChunk = codeMirrorLanguageChunk(id);
								if (languageChunk) return languageChunk;

								if (
									id.includes('@codemirror/view') ||
									id.includes('@codemirror/commands') ||
									id.includes('@codemirror/merge') ||
									id.includes('@codemirror/search') ||
									id.includes('@codemirror/theme-one-dark')
								)
									return 'vendor-codemirror-editor';

								if (id.includes('@codemirror/') || id.includes('codemirror'))
									return 'vendor-codemirror';

								if (id.includes('@atlaskit/pragmatic-drag-and-drop')) return 'vendor-dnd';
							},
						},
					],
				},
			},
		},
	},
	server: {
		proxy: {
			'/api': 'http://localhost:3001',
			'/ws': {
				target: 'ws://localhost:3001',
				ws: true,
			},
		},
	},
});
