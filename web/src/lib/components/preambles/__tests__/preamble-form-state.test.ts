import { describe, expect, it, vi } from 'vitest';
import { PREAMBLE_FILE_CONTEXT_SEPARATOR, type Preamble } from '$shared/preambles';
import { globalPreamble } from './preamble-fixtures.js';
import { PreambleFormState } from '../preamble-form-state.svelte';

describe('PreambleFormState', () => {
	it('builds global definitions without hidden path drafts', () => {
		const form = new PreambleFormState();
		form.title = '  Repository conventions  ';
		form.buffer.replaceContent('Keep exact whitespace.\n');
		form.scopeType = 'project-paths';
		form.addPath('/workspace/project');
		form.scopeType = 'global';

		expect(form.buildDefinition()).toEqual({
			enabled: false,
			title: 'Repository conventions',
			content: 'Keep exact whitespace.\n',
			agentIds: [],
			tagFilter: { mode: 'any', tags: [] },
			scope: { type: 'global' },
		});
	});

	it('defaults new entries to manual and preserves an edited disabled value', () => {
		expect(new PreambleFormState().enabled).toBe(false);
		expect(new PreambleFormState(null, true).enabled).toBe(false);

		const form = new PreambleFormState({
			id: 'disabled',
			enabled: false,
			title: 'Disabled preamble',
			content: 'Disabled content',
			scope: { type: 'global' },
			agentIds: [],
			tagFilter: { mode: 'any', tags: [] },
			createdAt: '2029-01-01T00:00:00.000Z',
			updatedAt: '2029-01-01T00:00:00.000Z',
		});
		expect(form.enabled).toBe(false);
	});

	it('round-trips optional snippet short names and validates their syntax', () => {
		const form = new PreambleFormState({
			id: 'named',
			enabled: false,
			title: 'Named preamble',
			snippetShortName: 'manual_context',
			content: 'Manual context',
			scope: { type: 'global' },
			agentIds: [],
			tagFilter: { mode: 'any', tags: [] },
			createdAt: '2029-01-01T00:00:00.000Z',
			updatedAt: '2029-01-01T00:00:00.000Z',
		});

		expect(form.buildDefinition()).toMatchObject({ snippetShortName: 'manual_context' });
		form.snippetShortName = 'Invalid name';
		expect(form.snippetShortNameError).toContain('lowercase');
		expect(form.canSave).toBe(false);
		form.snippetShortName = '';
		expect(form.buildDefinition()).not.toHaveProperty('snippetShortName');
	});

	it('saves defaults only for active argument tokens in prompts', () => {
		const form = new PreambleFormState();
		form.title = 'Review';
		form.buffer.replaceContent('Review {{arguments}}');
		form.defaultArguments = 'staged';
		expect(form.buildDefinition().defaultArguments).toBe('staged');
		form.buffer.replaceContent('Review \\{{arguments}}');
		expect(form.buildDefinition()).not.toHaveProperty('defaultArguments');
		form.buffer.replaceContent('Review {{arguments}}');
		form.defaultArguments = 'x'.repeat(32001);
		expect(form.canSave).toBe(false);
	});

	it('rejects UUID aliases', () => {
		const form = new PreambleFormState();
		form.snippetShortName = '00000000-0000-4000-8000-000000000001';
		expect(form.snippetShortNameError).not.toBeNull();
	});

	it('allows optional short names on scripts and keeps their source', () => {
		const script: Preamble = {
			id: '00000000-0000-4000-8000-000000000001',
			builtIn: true,
			enabled: false,
			title: 'Script: garcon-amp',
			snippetShortName: 'amp',
			content: '',
			script: 'preamble(name="Amp")',
			scope: { type: 'global' as const },
			agentIds: [],
			tagFilter: { mode: 'any' as const, tags: [] },
			createdAt: '2029-01-01T00:00:00.000Z',
			updatedAt: '2029-01-01T00:00:00.000Z',
		};
		const form = new PreambleFormState(script);
		expect(form.hasChanges).toBe(false);
		expect(form.buildDefinition()).toMatchObject({ snippetShortName: 'amp', script: script.script, content: '' });

		form.snippetShortName = 'custom_script';
		expect(form.hasChanges).toBe(true);
		expect(form.snippetShortNameError).toBeNull();
		expect(form.buildDefinition()).toMatchObject({ snippetShortName: 'custom_script', script: script.script });

		form.snippetShortName = '';
		expect(form.buildDefinition()).not.toHaveProperty('snippetShortName');
		expect(form.canSave).toBe(true);

		form.snippetShortName = 'Bad Name';
		expect(form.snippetShortNameError).not.toBeNull();
		expect(form.canSave).toBe(false);

		const { snippetShortName: _name, builtIn: _builtIn, ...scriptBase } = script;
		const ownScript = new PreambleFormState({ ...scriptBase, id: 'own-script' });
		expect(ownScript.snippetShortName).toBe('');
		expect(ownScript.buildDefinition()).not.toHaveProperty('snippetShortName');
	});

	it('round-trips agent and tag filters and normalizes newly entered tags', () => {
		const form = new PreambleFormState({
			id: 'filtered',
			enabled: true,
			title: 'Filtered preamble',
			content: 'Filtered content',
			scope: { type: 'global' },
			agentIds: ['codex', 'unavailable-agent'],
			tagFilter: { mode: 'all', tags: ['backend', 'review-needed'] },
			createdAt: '2029-01-01T00:00:00.000Z',
			updatedAt: '2029-01-01T00:00:00.000Z',
		});

		expect(form.toggleAgent('codex')).toBe(true);
		form.tagInput = ' Release Ready ';
		expect(form.addTag()).toBe(true);
		form.tagInput = 'release-ready';
		expect(form.addTag()).toBe(false);
		expect(form.buildDefinition()).toMatchObject({
			agentIds: ['unavailable-agent'],
			tagFilter: {
				mode: 'all',
				tags: ['backend', 'review-needed', 'release-ready'],
			},
		});
	});

	it('keeps the saved folders if no usable draft folder remains while disabled', () => {
		const scope = {
			type: 'project-paths' as const,
			rules: [{ projectPath: '/original', includeNested: true }],
		};
		const form = new PreambleFormState({ ...globalPreamble('one', 'Notes', 'Check'), scope });
		form.enabled = false;
		form.pathRules[0].projectPath = ' ';
		expect(form.buildDefinition().scope).toEqual(scope);
		form.pathRules = [];
		expect(form.buildDefinition().scope).toEqual(scope);
	});

	it('keeps one nonblank folder per executor when Automatic is switched off', () => {
		const form = new PreambleFormState();
		form.scopeType = 'project-paths';
		form.addPath(' ');
		expect(form.buildDefinition().scope).toEqual({ type: 'global' });
		form.addPath('/docs');
		form.addPath('/docs');
		form.addPath('/docs');
		form.pathRules[2].executorId = 'local';
		form.pathRules[3].executorId = 'remote';
		expect(form.buildDefinition().scope).toEqual({
			type: 'project-paths',
			rules: [
				{ projectPath: '/docs', includeNested: false },
				{ projectPath: '/docs', executorId: 'remote', includeNested: false },
			],
		});
	});

	it('preserves independent nested choices across multiple path rules', () => {
		const form = new PreambleFormState();
		form.title = 'Scoped instructions';
		form.buffer.replaceContent('Use scoped instructions.');
		form.scopeType = 'project-paths';
		const first = form.addPath('/workspace/first');
		const second = form.addPath('/workspace/second');
		const firstRule = form.pathRules.find((rule) => rule.key === first);
		const secondRule = form.pathRules.find((rule) => rule.key === second);
		if (!firstRule || !secondRule) throw new Error('Expected path rules');
		firstRule.includeNested = true;
		secondRule.includeNested = false;

		expect(form.buildDefinition().scope).toEqual({
			type: 'project-paths',
			rules: [
				{ projectPath: '/workspace/first', includeNested: true },
				{ projectPath: '/workspace/second', includeNested: false },
			],
		});
	});

	it('rejects duplicate paths and reserved file-context text', () => {
		const form = new PreambleFormState();
		form.title = 'Scoped instructions';
		form.buffer.replaceContent(`Before${PREAMBLE_FILE_CONTEXT_SEPARATOR}after`);
		form.scopeType = 'project-paths';
		form.addPath('/workspace/project');
		form.addPath('/workspace/project');

		expect(form.contentError).toBeNull();
		form.enabled = true;
		expect(form.contentError).toContain('reserved');
		expect(form.pathRules.every((rule) => form.pathRuleError(rule.key)?.includes('unique'))).toBe(
			true,
		);
		expect(form.canSave).toBe(false);
	});

	it('identifies only blank or duplicate path rows as invalid', () => {
		const form = new PreambleFormState();
		form.scopeType = 'project-paths';
		const first = form.addPath('/workspace/project');
		const duplicate = form.addPath('/workspace/project');
		const blank = form.addPath(' ');
		const valid = form.addPath('/workspace/other');
		if (!first || !duplicate || !blank || !valid) throw new Error('Expected path rules');

		expect(form.pathRuleError(first)).toContain('unique');
		expect(form.pathRuleError(duplicate)).toContain('unique');
		expect(form.pathRuleError(blank)).toContain('at least one');
		expect(form.pathRuleError(valid)).toBeNull();
	});

	it('does not conflate backslashes with path separators', () => {
		const form = new PreambleFormState();
		form.title = 'Scoped instructions';
		form.buffer.replaceContent('Use scoped instructions.');
		form.scopeType = 'project-paths';
		form.addPath('/workspace/a\\b');
		form.addPath('/workspace/a/b');

		expect(form.canSave).toBe(true);
	});

	it('preserves distinct spaced and unspaced scope paths', () => {
		const form = new PreambleFormState();
		form.title = 'Scoped instructions';
		form.buffer.replaceContent('Synthetic instructions');
		form.scopeType = 'project-paths';
		form.addPath('/workspace/project');
		form.addPath('/workspace/project ');
		expect(form.canSave).toBe(true);
		expect(form.buildDefinition().scope).toEqual({
			type: 'project-paths',
			rules: [
				{ projectPath: '/workspace/project', includeNested: false },
				{ projectPath: '/workspace/project ', includeNested: false },
			],
		});
	});

	it('creates path-row identities without randomUUID', () => {
		const randomUUID = vi.spyOn(crypto, 'randomUUID').mockImplementation(() => {
			throw new Error('randomUUID is unavailable');
		});
		try {
			const form = new PreambleFormState();
			expect(form.addPath('/workspace/project')).toBeTruthy();
			form.reset({
				id: 'scoped',
				enabled: true,
				title: 'Scoped preamble',
				content: 'Scoped content',
				scope: {
					type: 'project-paths',
					rules: [{ projectPath: '/workspace/project', includeNested: true }],
				},
				agentIds: [],
				tagFilter: { mode: 'any', tags: [] },
				createdAt: '2029-01-01T00:00:00.000Z',
				updatedAt: '2029-01-01T00:00:00.000Z',
			});
			expect(form.pathRules[0]?.key).toBeTruthy();
		} finally {
			randomUUID.mockRestore();
		}
	});
});

it('builds script definitions with or without an optional short name', () => {
	const form = new PreambleFormState(null, true);
	form.title = 'example';
	form.snippetShortName = 'example';
	form.buffer.replaceContent('source\n');
	expect(form.canSave).toBe(true);
	expect(form.buildDefinition()).toEqual({
		enabled: false,
		title: 'example',
		content: '',
		script: 'source\n',
		snippetShortName: 'example',
		scope: { type: 'global' },
		agentIds: [],
		tagFilter: { mode: 'any', tags: [] },
	});
	form.snippetShortName = '';
	expect(form.buildDefinition()).not.toHaveProperty('snippetShortName');
});

it('measures the Python source limit in UTF-8 bytes', () => {
	const form = new PreambleFormState(null, true);
	form.buffer.replaceContent('é'.repeat(128 * 1024));
	expect(form.contentError).toBeNull();
	form.buffer.replaceContent(form.buffer.content + 'x');
	expect(form.contentError).toContain('256 KiB');
});
