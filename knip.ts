import { dirname, relative } from 'node:path';

const repositoryRoot = import.meta.dirname;

const svelteScriptBlock = /<script(?=[\s/>])((?:[^>"']|"[^"]*"|'[^']*')*)(?<!\/)>([\s\S]*?)<\/script>/gi;
const svelteNamespaceImport = /\bimport\s*\*\s*as\s+([A-Za-z_$][\w$]*)\s+from\s*["'][^"']+["']/g;
const svelteDynamicImport = /(?<![.\w$#])import\s*\(\s*(?:"[^"]+"|'[^']+')\s*\)/g;
const svelteModuleScript = /\bmodule\b|context\s*=\s*["']module["']/;
const svelteComponentExport = /\bexport\s+(?=(?:async\s+)?(?:function|const|let|var|class|type|interface|enum|default)\b)/g;
const rustContractImport = /\bimport\b([^;"']*)["'][./]*(contract\/[^"']+)["']/g;
const rustStringLiteral = /\b(?:br|r)(#*)"([\s\S]*?)"\1|"((?:\\[\s\S]|[^"\\])*)"/g;
const namespaceImport = /\* as (\w+)/;

function escapeRegExp(value: string): string {
	return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function namespaceMemberUses(text: string, namespaces: Iterable<string>): string[] {
	const uses = new Set<string>();
	for (const namespace of namespaces) {
		const name = escapeRegExp(namespace);
		for (const use of text.match(new RegExp(`\\b${name}\\.\\w+`, 'g')) ?? []) uses.add(use);
	}
	return [...uses];
}

function namespaceIsPassedWhole(text: string, namespace: string): boolean {
	return new RegExp(`\\b${escapeRegExp(namespace)}\\b(?!\\s*\\.)`).test(text);
}

function compileSvelte(source: string): string {
	const scripts = [...source.matchAll(svelteScriptBlock)].map(([, attributes, body]) =>
		svelteModuleScript.test(attributes) ? body : body.replace(svelteComponentExport, ''),
	);
	const scriptText = scripts.join('\n;\n');
	const markup = source.replace(svelteScriptBlock, '');
	const namespaces = [...scriptText.matchAll(svelteNamespaceImport)].map(([, namespace]) => namespace);
	return [
		scriptText,
		...(markup.match(svelteDynamicImport) ?? []),
		...namespaceMemberUses(markup, namespaces),
	].join(';\n');
}

function compileRust(source: string, path: string): string {
	const root = relative(dirname(path), repositoryRoot);
	const statements = new Set<string>();
	const memberUses = new Set<string>();
	const wholeNamespaces = new Set<string>();
	for (const [, , rawContent, normalContent] of source.matchAll(rustStringLiteral)) {
		const content = rawContent ?? normalContent ?? '';
		const imports = [...content.matchAll(rustContractImport)];
		if (imports.length === 0) continue;
		let rest = content;
		const namespaces = new Set<string>();
		for (const match of imports) {
			const [, names, file] = match;
			statements.add(`import${names}"${root}/${file}"`);
			rest = rest.replace(match[0], '');
			const namespace = namespaceImport.exec(names)?.[1];
			if (namespace) namespaces.add(namespace);
		}
		for (const use of namespaceMemberUses(rest, namespaces)) memberUses.add(use);
		for (const namespace of namespaces) {
			if (namespaceIsPassedWhole(rest, namespace)) wholeNamespaces.add(namespace);
		}
	}
	return [
		...statements,
		...memberUses,
		...[...wholeNamespaces].map((namespace) => `console.log(${namespace})`),
	].join(';\n');
}

export default {
	rules: { enumMembers: 'off', namespaceMembers: 'off', duplicates: 'off', unresolved: 'off' },
	ignoreDependencies: ['@inlang/plugin-message-format'],
	compilers: { svelte: compileSvelte, rs: compileRust },
	workspaces: {
		web: {
			entry: [
				'src/routes/**/+{page,page.server,layout,layout.server,error,server}{,@*}.{js,ts,svelte}',
				'src/hooks{,.server,.client}.{js,ts}',
				'src/service-worker/index.ts',
				'src/app.html',
				'vite.config.ts',
				'vitest.config.ts',
				'eslint.config.js',
				'scripts/**/*.{ts,js,mjs}',
				'src/**/*.test.{ts,js}',
				'src/lib/files/editor/__tests__/editor-contrast-fixture.ts',
				'src/lib/prompt-editor/__tests__/prompt-editor-contrast-fixture.ts',
				'src/lib/terminal/runtime/__tests__/terminal-contrast-fixture.ts',
				'src/lib/theme/__tests__/editor-font-fixture.ts',
				'../integration-tests/tests/**/*.{test,spec}.{ts,js}',
				'../integration-tests/scripts/**/*.ts',
				'../scripts/**/*.{ts,js,mjs}',
				'../parity/*.ts',
				'../parity/src/**/*.ts',
			],
			ignore: ['src/lib/theme/profiles/*.css'],
		},
		native: {
			entry: ['scripts/**/*.js', 'tests/**/*.js', 'src/**/*.js'],
			project: [],
		},
		contract: {
			includeEntryExports: true,
			entry: [
				'__tests__/*.test.js',
				'../crates/**/*.rs',
				'../crates/**/tests/{oracles,inputs}/**/*.{ts,js}',
			],
			ignoreIssues: {
				'garcon-agent-result.ts': ['exports', 'types'],
				'garcon-command-envelope.ts': ['exports', 'types'],
				'garcon-command-rejection.ts': ['exports', 'types'],
				'garcon-commands.ts': ['exports', 'types'],
				'garcon-resume-agent.ts': ['exports', 'types'],
				'garcon-start-agent.ts': ['exports', 'types'],
				'garcon-ticket-command.ts': ['exports', 'types'],
				'settings.ts': ['exports', 'types'],
				'ticket-commands.ts': ['exports', 'types'],
			},
		},
	},
};
