import { defineConfig } from 'vitest/config';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { CODEMIRROR_PACKAGES } from './codemirror-packages.ts';

const TEST_OPTIMIZED_DEPENDENCIES = [
	...CODEMIRROR_PACKAGES.filter((packageName) => packageName !== '@codemirror/legacy-modes'),
	'katex',
	'@replit/codemirror-vim',
];
const IMPORT_AUDIT_ENABLED = process.env.VITEST_IMPORT_AUDIT === '1';
const TESTS_RUN_ON_BUN = 'bun' in process.versions;

export default defineConfig({
	plugins: [svelte({ configFile: false, compilerOptions: { runes: true } })],
	optimizeDeps: {
		include: TEST_OPTIMIZED_DEPENDENCIES,
	},
	test: {
		vmMemoryLimit: '2GB',
		maxWorkers: TESTS_RUN_ON_BUN ? 4 : undefined,
		coverage: {
			provider: 'v8',
			enabled: false,
			include: ['src/**/*.{ts,svelte}'],
			exclude: [
				'src/**/*.test.ts',
				'src/**/__tests__/**',
				'src/lib/paraglide/**',
				'src/test/**',
			],
			excludeAfterRemap: true,
			reportOnFailure: true,
			reporter: [
				'text-summary',
				['text-summary', { file: 'summary.txt' }],
				'json-summary',
				'lcovonly',
			],
		},
		experimental: {
			importDurations: {
				print: IMPORT_AUDIT_ENABLED,
				limit: IMPORT_AUDIT_ENABLED ? 50 : 0,
			},
		},
		projects: [
			{
				extends: true,
				test: {
					name: 'logic',
					environment: 'node',
					globals: true,
					include: ['src/**/*.logic.test.ts'],
					isolate: false,
					pool: TESTS_RUN_ON_BUN ? 'forks' : 'threads',
					setupFiles: [],
				},
			},
			{
				extends: true,
				test: {
					name: 'ui',
					environment: 'happy-dom',
					environmentOptions: {
						happyDOM: { settings: { navigation: { disableChildPageNavigation: true } } },
					},
					exclude: ['src/**/*.logic.test.ts'],
					globals: true,
					hookTimeout: 30_000,
					include: ['src/**/*.test.ts'],
					pool: TESTS_RUN_ON_BUN ? 'forks' : 'vmThreads',
					setupFiles: ['./src/test/vitest-setup.ts'],
				},
			},
		],
		server: {
			deps: {
				inline: [...CODEMIRROR_PACKAGES, '@replit/codemirror-vim', '@replit/codemirror-vim-core'],
			},
		},
		alias: {
			$lib: new URL('./src/lib', import.meta.url).pathname,
			$app: new URL('./src/test/app', import.meta.url).pathname,
			$shared: new URL('../contract', import.meta.url).pathname,
		},
	},
	resolve: {
		conditions: ['browser'],
		dedupe: [...CODEMIRROR_PACKAGES],
	},
});
