import { ESLint } from 'eslint';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import eslintConfig from '../../../eslint.config.js';

const eslint = new ESLint({
	cwd: fileURLToPath(new URL('../../../', import.meta.url)),
	overrideConfigFile: true,
	overrideConfig: eslintConfig,
});
beforeAll(async () => { await eslint.calculateConfigForFile('src/lib/components/example.ts'); }, 60_000);

describe('effective ESLint boundaries', () => {
	it.each([
		['events/example.ts', "import '$lib/chat/sync/router.svelte';"],
		['ws/example.ts', "import '../chat/sessions/chat-sessions.svelte.js';"],
		['events/example.ts', "export type { Chat } from '../chat/model';"],
		['ws/example.ts', "export type { Chat } from '$lib/chat/model';"],
		['events/workspace-router.ts', "import '$lib/chat/sessions/chat-sessions.svelte.js';"],
		['events/workspace-router.ts', "export type { Chat } from '$lib/chat/model';"],
		['events/example.ts', "import '$lib/app/example';"],
		['ws/example.ts', "import '$lib/app/example';"],
		['chat/sync/example.ts', "import '$lib/app/example';"],
	])('rejects forbidden imports in %s: %s', async (file, source) => {
		const [result] = await eslint.lintText(source, { filePath: 'src/lib/' + file });
		expect(result.messages.some(message => message.ruleId === '@typescript-eslint/no-restricted-imports')).toBe(true);
	});

	it('allows the workspace router to reference the chat sessions type', async () => {
		const [result] = await eslint.lintText("export type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';", {
			filePath: 'src/lib/events/workspace-router.ts',
		});
		expect(result.messages).toEqual([]);
	});

	it.each([
		'src/lib/components/example.ts',
		'src/lib/api/example.ts',
		'src/lib/chat/example.ts',
		'src/lib/chat/sync/example.ts',
		'src/lib/utils/example.ts',
		'src/lib/workspace/workspace-shortcuts.ts',
		'src/lib/chat/__tests__/example.test.ts',
	])('keeps the icon restriction in %s', async (filePath) => {
		const config = await eslint.calculateConfigForFile(filePath);
		expect(config.rules['no-restricted-imports'][1].paths).toContainEqual(expect.objectContaining({ name: '@lucide/svelte' }));
		const [result] = await eslint.lintText("import { Search } from '@lucide/svelte'; export { Search };", { filePath });
		expect(result.messages.some(message => message.ruleId === 'no-restricted-imports')).toBe(true);
	});

	it.each(['src/lib/api/example.ts', 'src/lib/chat/example.ts', 'src/lib/chat/sync/example.ts', 'src/lib/utils/example.ts', 'src/lib/workspace/workspace-shortcuts.ts'])('retains the component boundary in %s', async (filePath) => {
		const [result] = await eslint.lintText("import type { Example } from '$lib/components/example'; export type { Example };", { filePath });
		expect(result.messages.some(message => message.ruleId === 'no-restricted-imports')).toBe(true);
	});

	it.each([
		['example.ts', "import type { Chat } from '$lib/chat/model'; export type { Chat };"],
		['chats.ts', "import type { SessionAgentId } from '$lib/chat/sessions/chat-session-types.js'; export type { SessionAgentId };"],
		['example.ts', "import './../chat/x';"],
		['example.ts', "import '$lib/api/../chat/x';"],
		['example.ts', "import '$lib/utils/../chat/x';"],
		['example.ts', "import '$lib/stores/auth.svelte.js';"],
		['client.ts', "import '$lib/chat/sessions/chat-session-types.js';"],
		['chats.ts', "import '$lib/auth/session';"],
	])('rejects API feature imports in %s: %s', async (name, source) => {
		const [result] = await eslint.lintText(source, { filePath: 'src/lib/api/' + name });
		expect(result.messages.some(message => message.ruleId === 'no-restricted-imports')).toBe(true);
	});

	it.each([
		['client.ts', "export { getAuthToken } from '$lib/auth/session'; export { appPath } from '$lib/deployment/paths.js';"],
		['example.ts', "import '$lib/utils/example'; import '$shared/git'; import '$lib/paraglide/messages.js';"],
		['__tests__/example.test.ts', "import '$lib/chat/example';"],
	])('allows the intended dependencies in api/%s', async (name, source) => {
		const [result] = await eslint.lintText(source, { filePath: 'src/lib/api/' + name });
		expect(result.messages).toEqual([]);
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
		['src/service-worker/service-worker-helpers.ts', '../lib/app/workspace-services', false],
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

	it.each([
		'src/lib/chat/example.ts',
		'src/lib/components/chat/example.ts',
		'src/lib/api/example.ts',
		'src/lib/utils/example.ts',
		'src/routes/example.ts',
		'src/service-worker/example.ts',
		'vite.config.ts',
	])('requires $shared for contract imports in %s', async (filePath) => {
		for (const source of [
			"import { value } from '@garcon/contract/attachments'; export { value };",
			"import type { Value } from '@garcon/contract/chat-types'; export type { Value };",
			"import { value } from '@garcon/contract'; export { value };",
			"import { value } from '../../contract/attachments'; export { value };",
			"import type { Value } from '../../../contract/chat-types'; export type { Value };",
		]) {
			const [result] = await eslint.lintText(source, { filePath });
			expect(result.messages.some(message => message.ruleId === 'no-restricted-imports')).toBe(true);
		}
		const [allowed] = await eslint.lintText("import { value } from '$shared/attachments'; export { value };", { filePath });
		expect(allowed.messages).toEqual([]);
	});

	it.each([
		['src/lib/chat/example.ts', "import { value } from '$lib/components/chat/Example.svelte'; export { value };"],
		['src/lib/utils/example.ts', "import { value } from '$lib/components/chat/Example.svelte'; export { value };"],
		['src/lib/api/example.ts', "import { value } from '$lib/chat/example.js'; export { value };"],
	])('retains existing no-restricted-imports patterns in %s', async (filePath, source) => {
		const [result] = await eslint.lintText(source, { filePath });
		expect(result.messages.some(message => message.ruleId === 'no-restricted-imports')).toBe(true);
	});
	it.each([
		'<button>Save changes</button>',
		'<button>{#if ok}Save changes{/if}</button>',
		'<input placeholder="search" />',
		'<input aria-label="Search chats" />',
		'<input aria-description="Search help" />',
		'<p>{open ? "Open file" : "Closed file"}</p>',
		'<p>{`Open ${name} file`}</p>',
		'<button aria-label={open ? "Copied hash" : "Copy hash"}></button>',
		'<button aria-label={`Copy ${name}`}></button>',
	])('rejects untranslated text in %s', async (source) => {
		const [result] = await eslint.lintText(
			`<script lang="ts">let ok = true; let open = true; let name = "x"; let kind = "chat"; let label = "x"; let other = "y";</script>\n${source}`,
			{ filePath: 'src/lib/components/example.svelte' },
		);
		expect(
			result.messages.some(
				(message) =>
					message.ruleId === 'no-restricted-syntax' &&
					message.message.includes('Add this text'),
			),
		).toBe(true);
	});

	it.each([
		'<p><code>literal code</code></p>',
		'<p><kbd>Ctrl</kbd></p>',
		'<p class={open ? "Active" : "idle"}></p>',
		'<p>{kind === "chat" ? label : other}</p>',
		'<button aria-label={kind === "chat" ? label : other}></button>',
		'<p title="G-42"></p>',
		'<p>{branch || "HEAD"}</p>',
	])('allows code, class names and keys in %s', async (source) => {
		const [result] = await eslint.lintText(
			`<script lang="ts">let open = true; let kind = "chat"; let label = "x"; let other = "y"; let branch = "";</script>\n${source}`,
			{ filePath: 'src/lib/components/example.svelte' },
		);
		expect(
			result.messages.filter(
				(message) =>
					message.ruleId === 'no-restricted-syntax' &&
					message.message.includes('Add this text'),
			),
		).toEqual([]);
	});

});
