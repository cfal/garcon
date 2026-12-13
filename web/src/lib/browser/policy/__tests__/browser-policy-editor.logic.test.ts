import { describe, expect, it, vi } from 'vitest';
import type { BrowserPolicyApi } from '$lib/api/browser.js';
import type { BrowserAgentPolicy } from '$shared/browser';
import { BrowserPolicyEditor, validateBrowserSiteRules } from '../browser-policy-editor.svelte.js';
import { browserSitePatternKey, parseBrowserSitePattern } from '../browser-site-pattern.js';

const policy: BrowserAgentPolicy = {
	defaults: { access: 'allow', downloads: 'allow', uploads: 'deny' },
	sites: [{ pattern: '*.example.com', access: 'deny', downloads: null, uploads: null }],
};

function pattern(raw: string) {
	const parsed = parseBrowserSitePattern(raw);
	return 'pattern' in parsed ? parsed.pattern : parsed.problem;
}

function editor(api: Partial<BrowserPolicyApi> = {}) {
	let next = 0;
	const fake = {
		read: vi.fn<BrowserPolicyApi['read']>(async () => policy),
		save: vi.fn<BrowserPolicyApi['save']>(async (saved) => saved),
		...api,
	} satisfies BrowserPolicyApi;
	return {
		api: fake,
		editor: new BrowserPolicyEditor({ api: fake, createId: () => `rule-${++next}` }),
	};
}

describe('browser site patterns', () => {
	it('accepts hosts, subdomain wildcards, schemes and ports like the controller', () => {
		expect(pattern('Example.com')).toEqual({
			scheme: null,
			host: 'example.com',
			wildcard: false,
			port: null,
		});
		expect(pattern('*.example.com')).toMatchObject({ wildcard: true, host: 'example.com' });
		expect(pattern('https://localhost:3000')).toEqual({
			scheme: 'https',
			host: 'localhost',
			wildcard: false,
			port: 3000,
		});
		expect(pattern('example.com:80')).toMatchObject({ port: 80 });
		expect(pattern('127.0.0.1')).toMatchObject({ host: '127.0.0.1' });
	});

	it('rejects paths, foreign schemes, inner wildcards, wildcard addresses and empty input', () => {
		for (const raw of [
			'example.com/path',
			'ftp://example.com',
			'a.*.example.com',
			'*.127.0.0.1',
			'example.com:',
			'user@example.com',
			'*.',
		]) {
			expect(pattern(raw)).toBe('invalid');
		}
		expect(pattern('   ')).toBe('empty');
		expect(pattern(`${'a'.repeat(260)}.com`)).toBe('too-long');
	});

	it('rejects backslashes and empty labels and folds a trailing dot like the controller', () => {
		for (const raw of ['example.com\\foo:8080', '*..example.com', '.example.com', 'a..b.com']) {
			expect(pattern(raw)).toBe('invalid');
		}
		expect(pattern('example.com.')).toMatchObject({ host: 'example.com' });
		const key = (raw: string) => {
			const parsed = parseBrowserSitePattern(raw);
			return 'pattern' in parsed ? browserSitePatternKey(parsed.pattern) : parsed.problem;
		};
		expect(key('example.com.')).toBe(key('example.com'));
	});

	it('treats patterns that differ only in case or whitespace as duplicates', () => {
		const left = parseBrowserSitePattern(' Example.com ');
		const right = parseBrowserSitePattern('example.com');
		expect('pattern' in left && 'pattern' in right).toBe(true);
		if ('pattern' in left && 'pattern' in right)
			expect(browserSitePatternKey(left.pattern)).toBe(browserSitePatternKey(right.pattern));
		const errors = validateBrowserSiteRules([
			{ id: 'a', pattern: 'example.com' },
			{ id: 'b', pattern: 'EXAMPLE.com' },
			{ id: 'c', pattern: 'https://example.com' },
			{ id: 'd', pattern: 'nope/' },
		]);
		expect(Object.keys(errors).sort()).toEqual(['b', 'd']);
	});
});

describe('BrowserPolicyEditor', () => {
	it('loads the policy as drafts with inherited permissions', async () => {
		const { editor: subject } = editor();
		await subject.load();
		expect(subject.status).toBe('ready');
		expect(subject.rules).toEqual([
			{
				id: 'rule-1',
				pattern: '*.example.com',
				access: 'deny',
				downloads: 'inherit',
				uploads: 'inherit',
			},
		]);
		expect(subject.dirty).toBe(false);
		expect(subject.canSave).toBe(false);
	});

	it('blocks saving invalid drafts and saves valid ones as the controller accepted them', async () => {
		const { api, editor: subject } = editor();
		await subject.load();
		const id = subject.addRule();
		expect(id).toBe('rule-2');
		expect(subject.canSave).toBe(false);
		subject.setRulePattern(id!, ' Docs.Example.org ');
		subject.setRulePermission(id!, 'uploads', 'allow');
		subject.setDefault('downloads', 'deny');
		expect(subject.canSave).toBe(true);
		expect(await subject.save()).toBe(true);
		expect(api.save).toHaveBeenCalledWith({
			defaults: { access: 'allow', downloads: 'deny', uploads: 'deny' },
			sites: [
				{ pattern: '*.example.com', access: 'deny', downloads: null, uploads: null },
				{ pattern: 'Docs.Example.org', access: null, downloads: null, uploads: 'allow' },
			],
		});
		expect(subject.saved).toBe(true);
		expect(subject.dirty).toBe(false);
	});

	it('keeps the draft and reports the controller error when saving fails', async () => {
		const { editor: subject } = editor({
			save: vi.fn<BrowserPolicyApi['save']>(async () => {
				throw new Error('Duplicate site pattern: example.com');
			}),
		});
		await subject.load();
		subject.setDefault('access', 'deny');
		expect(await subject.save()).toBe(false);
		expect(subject.saveError).toBe('Duplicate site pattern: example.com');
		expect(subject.saved).toBe(false);
		expect(subject.dirty).toBe(true);
		expect(subject.defaults.access).toBe('deny');
	});

	it('reports a failed load without pretending the policy is editable', async () => {
		const { editor: subject } = editor({
			read: vi.fn<BrowserPolicyApi['read']>(async () => {
				throw new Error('offline');
			}),
		});
		await subject.load();
		expect(subject.status).toBe('load-failed');
		expect(subject.loadError).toBe('offline');
		expect(subject.canSave).toBe(false);
	});
});
