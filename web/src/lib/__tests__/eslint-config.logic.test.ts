import { ESLint } from 'eslint';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';

const eslint = new ESLint({ cwd: fileURLToPath(new URL('../../../', import.meta.url)) });
beforeAll(async () => { await eslint.calculateConfigForFile('src/lib/components/example.ts'); }, 60_000);

describe('effective ESLint boundaries', () => {
	it.each([
		'src/lib/components/example.ts',
		'src/lib/chat/example.ts',
		'src/lib/utils/example.ts',
		'src/lib/workspace/workspace-shortcuts.ts',
		'src/lib/chat/__tests__/example.test.ts',
	])('keeps the icon restriction in %s', async (filePath) => {
		const config = await eslint.calculateConfigForFile(filePath);
		expect(config.rules['no-restricted-imports'][1].paths).toContainEqual(expect.objectContaining({ name: '@lucide/svelte' }));
		const [result] = await eslint.lintText("import { Search } from '@lucide/svelte'; export { Search };", { filePath });
		expect(result.messages.some(message => message.ruleId === 'no-restricted-imports')).toBe(true);
	});

	it.each(['src/lib/chat/example.ts', 'src/lib/utils/example.ts', 'src/lib/workspace/workspace-shortcuts.ts'])('retains the component boundary in %s', async (filePath) => {
		const [result] = await eslint.lintText("import type { Example } from '$lib/components/example'; export type { Example };", { filePath });
		expect(result.messages.some(message => message.ruleId === 'no-restricted-imports')).toBe(true);
	});

	it('keeps utilities independent and API handling owned by the API layer', async () => {
		for (const [filePath, source, rule] of [
			['src/lib/utils/example.ts', "import { value } from '$lib/chat/example'; export { value };", 'no-restricted-imports'],
			['src/lib/chat/example.ts', "import { apiFetch as rawFetch } from '$lib/api/client'; export { rawFetch };", 'no-restricted-syntax'],
		]) {
			const [result] = await eslint.lintText(source, { filePath });
			expect(result.messages.some(message => message.ruleId === rule)).toBe(true);
		}
		const [allowed] = await eslint.lintText("import { apiFetch } from './client'; export { apiFetch };", { filePath: 'src/lib/api/example.ts' });
		expect(allowed.messages).toEqual([]);
	});

	it.each([
		['src/routes/example.ts', "import { apiFetch } from '$lib/api/client'; export { apiFetch };"],
		['src/lib/chat/example.ts', "export { apiFetch as fetch } from '$lib/api/client';"],
		['src/lib/chat/example.ts', "import * as client from '$lib/api/client'; export const fetch = client.apiFetch;"],
		['src/lib/chat/example.ts', "export const fetch = (await import('$lib/api/client')).apiFetch;"],
		['src/lib/chat/example.ts', "export const { apiFetch: fetch } = await import('$lib/api/client');"],
		['src/lib/chat/example.ts', "import * as client from '$lib/api/client'; export const fetch = client['apiFetch'];"],
	])('rejects raw API access in %s: %s', async (filePath, source) => {
		const [result] = await eslint.lintText(source, { filePath });
		expect(result.messages.some(message => message.ruleId === 'no-restricted-syntax')).toBe(true);
	});

	it.each([
		['workspace/example.ts', '$lib/chat/example'],
		['workspace/example.ts', '$lib/app/workspace-services'],
		['workspace/workspace-shortcuts.ts', '../chat/example'],
		['workspace/workspace-shortcuts.ts', '$lib/app/workspace-services'],
		['workspace/workspace-shortcuts.ts', '$lib/api/client'],
		['context/index.ts', '$lib/app/workspace-services'],
		['chat/example.ts', '../app/workspace-services'],
		['components/example.ts', '$lib/app/workspace-services'],
	])('blocks runtime imports in %s from %s', async (file, path) => {
		const [result] = await eslint.lintText(`import { value } from '${path}'; export { value };`, {
			filePath: `src/lib/${file}`,
		});
		expect(result.messages.some(message => message.ruleId === '@typescript-eslint/no-restricted-imports')).toBe(true);
	});

	it.each([
		['src/service-worker-helpers.ts', './lib/app/workspace-services', false],
		['src/lib/workspace/placement/example.ts', '../surface-types', true],
		['src/lib/workspace/placement/example.ts', '../surface-types.js', true],
		['src/lib/workspace/placement/example.ts', '../../chat/x', false],
	])('checks relative imports in %s from %s', async (filePath, path, allowed) => {
		const [result] = await eslint.lintText(`import { value } from '${path}'; export { value };`, { filePath });
		if (allowed) expect(result.messages).toEqual([]);
		else expect(result.messages.some(message => message.ruleId === '@typescript-eslint/no-restricted-imports')).toBe(true);
	});

	it.each([
		['workspace/example.ts', '$lib/chat/example', false],
		['workspace/workspace-shortcuts.ts', '$lib/chat/example', true],
		['workspace/workspace-shortcuts.ts', '$lib/app/workspace-services', false],
		['context/index.ts', '$lib/app/workspace-services', true],
	])('limits type imports in %s from %s', async (file, path, allowed) => {
		const [result] = await eslint.lintText(`import type { Value } from '${path}'; export type { Value };`, {
			filePath: `src/lib/${file}`,
		});
		expect(result.messages.some(message => message.ruleId === '@typescript-eslint/no-restricted-imports')).toBe(!allowed);
	});
});
