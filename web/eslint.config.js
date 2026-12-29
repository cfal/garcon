import js from '@eslint/js';
import eslintConfigPrettier from 'eslint-config-prettier/flat';
import { defineConfig } from 'eslint/config';
import svelte from 'eslint-plugin-svelte';
import globals from 'globals';
import ts from 'typescript-eslint';

const restrictedPaths = [{
	name: '@lucide/svelte',
	message: 'Import individual icons from @lucide/svelte/icons/*.',
}];
const componentBoundary = {
	regex: '^(?:\\$lib/components/|(?:\\.\\.?/)+components/)',
	message: 'Move reusable behavior to its domain; non-component modules cannot import components.',
};
const contractImportPattern = {
	regex: '^(?:@garcon/contract(?:/|$)|(?:\\.\\.?/)+contract(?:/|$))',
	message: 'Import contract modules through $shared instead of @garcon/contract or a relative path.',
};

function apiImports(exceptions = '') {
	const allowed = String.raw`(?:api|utils)/|paraglide/messages(?:\.[jt]s)?$`;
	return {
		paths: restrictedPaths,
		patterns: [
			componentBoundary,
			contractImportPattern,
			{
				regex: String.raw`(?:(?:^|/)\.\.(?:/|$)|^\$lib/(?!${allowed}${exceptions}))`,
				message: 'API modules cannot import feature domains, including types.',
			},
		],
	};
}

function libPrefix(depth = 1) {
	return `^(?:\\$lib/|\\./lib/|(?:\\./)?(?:\\.\\./){${depth},}(?:lib/)?)`;
}
const appBoundary = {
	regex: libPrefix(1) + 'app(?:/|$)',
	message: 'Keep application wiring in lib/app and routes.',
};
const chatBoundary = {
	regex: libPrefix() + 'chat(?:/|$)',
	message: 'Keep chat state and handlers in lib/chat.',
};
function workspaceBoundary(depth = 1) {
	return {
		regex: libPrefix(depth) + '(?!(?:workspace|utils|paraglide|app|components)(?:/|$))[^./]+(?:/|$)',
		message: 'Keep feature dependencies out of the workspace kernel.',
	};
}
const rawFetchSyntax = {
	selector: [
		'ImportSpecifier[imported.name="apiFetch"]',
		'ExportSpecifier[local.name="apiFetch"]',
		'MemberExpression[computed=false][property.name="apiFetch"]',
		'MemberExpression[computed=true][property.value="apiFetch"]',
		'ObjectPattern > Property[key.name="apiFetch"]',
	].join(', '),
	message: 'Keep raw authenticated HTTP handling in lib/api; consume a domain API function.',
};
const untranslatedText = String.raw`[value=/^(?!\s*(px|MiB|stderr|\(JSON\))\s*$)[^]*\p{L}{2,}/u]`;
const translatableAttributes = 'aria-label|aria-description|title|placeholder|alt';
const untranslatedExpressionLiteral = String.raw`[value=/^\p{Lu}\p{Ll}|\s\p{L}/u]`;
const untranslatedTemplateLiteral = String.raw`[value.cooked=/^\p{Lu}\p{Ll}|\s\p{L}/u]`;
const untranslatedSyntax = [
	String.raw`SvelteText${untranslatedText}:not(SvelteElement[name.name=/^(code|kbd|pre|style|script)$/] *):not(SvelteStyleElement *):not(SvelteScriptElement *)`,
	String.raw`SvelteAttribute[key.name=/^(${translatableAttributes})$/] > SvelteLiteral[value=/\p{L}{2,}/u]`,
	String.raw`SvelteMustacheTag:not(SvelteAttribute > SvelteMustacheTag):not(SvelteStyleDirective > SvelteMustacheTag) Literal${untranslatedExpressionLiteral}`,
	String.raw`SvelteMustacheTag:not(SvelteAttribute > SvelteMustacheTag):not(SvelteStyleDirective > SvelteMustacheTag) TemplateElement${untranslatedTemplateLiteral}`,
	String.raw`SvelteAttribute[key.name=/^(${translatableAttributes})$/] SvelteMustacheTag Literal${untranslatedExpressionLiteral}`,
	String.raw`SvelteAttribute[key.name=/^(${translatableAttributes})$/] SvelteMustacheTag TemplateElement${untranslatedTemplateLiteral}`,
].map((selector) => ({
	selector,
	message: 'Add this text to web/messages and use the message, so every language can translate it.',
}));
const workspaceTypeConsumers = [
	'src/lib/workspace/file-dialog-coordinator.ts',
	'src/lib/workspace/workspace-chat-tiling.ts',
	'src/lib/workspace/workspace-context.svelte.ts',
	'src/lib/workspace/workspace-coordinator.svelte.ts',
	'src/lib/workspace/workspace-presentation-controller.svelte.ts',
	'src/lib/workspace/workspace-project-path-resolution.ts',
	'src/lib/workspace/workspace-resource-ports.ts',
	'src/lib/workspace/workspace-shortcuts.ts',
	'src/lib/workspace/workspace-window-destruction-service.ts',
];

export default defineConfig(
	{
		ignores: [
			'.svelte-kit/**',
			'build/**',
			'coverage/**',
			'dist/**',
			'node_modules/**',
			'src/lib/paraglide/**',
		],
	},
	js.configs.recommended,
	ts.configs.recommended,
	svelte.configs['flat/recommended'],
	eslintConfigPrettier,
	svelte.configs['flat/prettier'],
	{
		linterOptions: {
			reportUnusedDisableDirectives: 'error',
		},
		languageOptions: {
			ecmaVersion: 'latest',
			sourceType: 'module',
			globals: {
				...globals.browser,
				...globals.node,
			},
		},
		rules: {
			'svelte/prefer-svelte-reactivity': 'off',
			'svelte/no-navigation-without-resolve': 'off',
			'no-empty': ['error', { allowEmptyCatch: true }],
			'@typescript-eslint/no-unused-vars': [
				'error',
				{
					argsIgnorePattern: '^_',
					caughtErrorsIgnorePattern: '^_',
					varsIgnorePattern: '^_',
				},
			],
			'no-restricted-imports': [
				'error',
				{
					paths: restrictedPaths,
					patterns: [contractImportPattern],
				},
			],
		},
	},
	{
		files: ['**/*.svelte', '**/*.svelte.ts'],
		languageOptions: {
			parserOptions: {
				parser: ts.parser,
				svelteConfig: { compilerOptions: { runes: true } },
			},
		},
	},
	{
		files: ['src/lib/**/*.{ts,svelte}'],
		ignores: ['src/lib/components/**', 'src/lib/**/__tests__/**'],
		rules: {
			'no-restricted-imports': [
				'error',
				{
					paths: restrictedPaths,
					patterns: [componentBoundary, contractImportPattern],
				},
			],
		},
	},
	{
		files: ['src/lib/api/**/*.{ts,svelte}'],
		ignores: ['src/lib/api/**/__tests__/**'],
		rules: { 'no-restricted-imports': ['error', apiImports()] },
	},
	{
		files: ['src/lib/api/client.ts'],
		rules: { 'no-restricted-imports': ['error', apiImports('|(?:auth/session|deployment/paths)(?:\\.[jt]s)?$')] },
	},
	{
		files: ['src/lib/utils/**/*.{ts,svelte}'],
		ignores: ['src/lib/utils/**/__tests__/**'],
		rules: {
			'no-restricted-imports': [
				'error',
				{
					paths: restrictedPaths,
					patterns: [
						componentBoundary,
						contractImportPattern,
						{
							regex: '^(?:\\$lib/(?!utils/)|\\.\\./)',
							message:
								'Utilities cannot import higher layers; use $lib/utils for cross-folder utility imports.',
						},
					],
				},
			],
		},
	},
	{
		files: ['src/**/*.{ts,svelte,js}'],
		ignores: [
			'src/routes/**',
			'src/lib/app/**',
			'src/**/__tests__/**',
			'src/lib/components/shared/CommandMenu.svelte',
		],
		rules: {
			'@typescript-eslint/no-restricted-imports': ['error', { patterns: [appBoundary] }],
		},
	},
	{
		files: ['src/lib/{events,ws}/**/*.{ts,svelte,js}'],
		ignores: ['src/lib/**/__tests__/**'],
		rules: {
			'@typescript-eslint/no-restricted-imports': ['error', {
				patterns: [appBoundary, chatBoundary],
			}],
		},
	},
	{
		files: ['src/lib/events/workspace-router.ts'],
		rules: {
			'@typescript-eslint/no-restricted-imports': ['error', {
				patterns: [
					appBoundary,
					{ ...chatBoundary, regex: libPrefix() + String.raw`chat/sessions/chat-sessions\.svelte\.js$`, allowTypeImports: true },
					{ ...chatBoundary, regex: libPrefix() + String.raw`chat(?!/sessions/chat-sessions\.svelte\.js$)(?:/|$)` },
				],
			}],
		},
	},
	{
		files: ['src/lib/context/**'],
		ignores: ['src/lib/context/**/__tests__/**'],
		rules: {
			'@typescript-eslint/no-restricted-imports': ['error', {
				patterns: [{ ...appBoundary, allowTypeImports: true }],
			}],
		},
	},
	{
		files: ['src/lib/workspace/**/*.{ts,svelte,js}'],
		ignores: ['src/lib/workspace/**/__tests__/**'],
		rules: {
			'@typescript-eslint/no-restricted-imports': ['error', {
				patterns: [appBoundary, workspaceBoundary(1)],
			}],
		},
	},
	{
		files: ['src/lib/workspace/*/**/*.{ts,svelte,js}'],
		ignores: ['src/lib/workspace/**/__tests__/**'],
		rules: {
			'@typescript-eslint/no-restricted-imports': ['error', {
				patterns: [appBoundary, workspaceBoundary(2)],
			}],
		},
	},
	{
		files: workspaceTypeConsumers,
		rules: {
			'@typescript-eslint/no-restricted-imports': ['error', {
				patterns: [appBoundary, { ...workspaceBoundary(1), allowTypeImports: true }],
			}],
		},
	},
	{
		files: [
			'src/lib/workspace/placement/browser-placement-service.ts',
			'src/lib/workspace/placement/file-placement-service.ts',
		],
		rules: {
			'@typescript-eslint/no-restricted-imports': ['error', {
				patterns: [appBoundary, { ...workspaceBoundary(2), allowTypeImports: true }],
			}],
		},
	},
	{
		files: ['src/**/*.{ts,svelte}'],
		ignores: ['src/lib/api/**', 'src/**/__tests__/**'],
		rules: { 'no-restricted-syntax': ['error', rawFetchSyntax] },
	},
	{
		files: ['src/**/*.svelte'],
		ignores: ['src/**/__tests__/**', 'src/lib/components/settings/TypographyPreview.svelte'],
		rules: { 'no-restricted-syntax': ['error', rawFetchSyntax, ...untranslatedSyntax] },
	},
	{
		files: ['src/**/*.{ts,svelte}'],
		ignores: ['src/**/__tests__/**', 'src/**/*.test.ts', 'src/test/**'],
		rules: {
			complexity: ['error', 30],
			'max-lines-per-function': ['error', 150],
			'svelte/max-lines-per-block': ['error', { script: 300 }],
		},
	},
	{
		files: ['**/*.svelte'],
		rules: {
			'@typescript-eslint/no-unused-expressions': 'off',
		},
	},
	{
		files: ['src/**/*.test.ts'],
		rules: {
			'@typescript-eslint/no-explicit-any': 'off',
		},
	},
);
