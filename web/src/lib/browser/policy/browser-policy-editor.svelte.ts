import { browserPolicyApi, type BrowserPolicyApi } from '$lib/api/browser.js';
import * as m from '$lib/paraglide/messages.js';
import { createRandomId } from '$lib/utils/random-id.js';
import {
	BROWSER_MAX_POLICY_SITES,
	type BrowserAgentPolicy,
	type BrowserPermission,
	type BrowserSitePermissions,
} from '$shared/browser';
import { browserSitePatternKey, parseBrowserSitePattern } from './browser-site-pattern.js';

export type BrowserPolicyPermissionKind = keyof BrowserSitePermissions;
export type BrowserRulePermission = BrowserPermission | 'inherit';

export const BROWSER_POLICY_PERMISSION_KINDS: readonly BrowserPolicyPermissionKind[] = [
	'access',
	'downloads',
	'uploads',
];

export interface BrowserSiteRuleDraft {
	readonly id: string;
	readonly pattern: string;
	readonly access: BrowserRulePermission;
	readonly downloads: BrowserRulePermission;
	readonly uploads: BrowserRulePermission;
}

export type BrowserPolicyEditorStatus = 'idle' | 'loading' | 'ready' | 'load-failed';

function errorMessage(error: unknown, fallback: string): string {
	return error instanceof Error && error.message ? error.message : fallback;
}

function draftRules(policy: BrowserAgentPolicy, createId: () => string): BrowserSiteRuleDraft[] {
	return policy.sites.map((site) => ({
		id: createId(),
		pattern: site.pattern,
		access: site.access ?? 'inherit',
		downloads: site.downloads ?? 'inherit',
		uploads: site.uploads ?? 'inherit',
	}));
}

function ruleValue(value: BrowserRulePermission): BrowserPermission | null {
	return value === 'inherit' ? null : value;
}

export function validateBrowserSiteRules(
	rules: readonly Pick<BrowserSiteRuleDraft, 'id' | 'pattern'>[],
): Record<string, string> {
	const errors: Record<string, string> = {};
	const seen = new Map<string, string>();
	for (const rule of rules) {
		const parsed = parseBrowserSitePattern(rule.pattern);
		if ('problem' in parsed) {
			errors[rule.id] =
				parsed.problem === 'empty'
					? m.settings_browser_pattern_required()
					: parsed.problem === 'too-long'
						? m.settings_browser_pattern_too_long()
						: m.settings_browser_pattern_invalid();
			continue;
		}
		const key = browserSitePatternKey(parsed.pattern);
		if (seen.has(key)) errors[rule.id] = m.settings_browser_pattern_duplicate();
		else seen.set(key, rule.id);
	}
	return errors;
}

export interface BrowserPolicyEditorOptions {
	api?: BrowserPolicyApi;
	createId?: () => string;
}

export class BrowserPolicyEditor {
	status = $state<BrowserPolicyEditorStatus>('idle');
	loadError = $state<string | null>(null);
	saveError = $state<string | null>(null);
	saving = $state(false);
	saved = $state(false);
	defaults = $state<BrowserSitePermissions>({
		access: 'allow',
		downloads: 'allow',
		uploads: 'deny',
	});
	rules = $state<BrowserSiteRuleDraft[]>([]);

	readonly #api: BrowserPolicyApi;
	readonly #createId: () => string;
	#baseline = $state<string | null>(null);
	#loadGeneration = 0;

	constructor(options: BrowserPolicyEditorOptions = {}) {
		this.#api = options.api ?? browserPolicyApi;
		this.#createId = options.createId ?? createRandomId;
	}

	#ruleErrors = $derived(validateBrowserSiteRules(this.rules));
	#policy = $derived<BrowserAgentPolicy>({
		defaults: { ...this.defaults },
		sites: this.rules.map((rule) => ({
			pattern: rule.pattern.trim(),
			access: ruleValue(rule.access),
			downloads: ruleValue(rule.downloads),
			uploads: ruleValue(rule.uploads),
		})),
	});

	get ruleErrors(): Readonly<Record<string, string>> {
		return this.#ruleErrors;
	}

	get policy(): BrowserAgentPolicy {
		return this.#policy;
	}

	get dirty(): boolean {
		return this.#baseline !== null && JSON.stringify(this.#policy) !== this.#baseline;
	}

	get canAddRule(): boolean {
		return this.rules.length < BROWSER_MAX_POLICY_SITES;
	}

	get canSave(): boolean {
		return (
			this.status === 'ready' &&
			this.dirty &&
			!this.saving &&
			Object.keys(this.#ruleErrors).length === 0
		);
	}

	async load(): Promise<void> {
		const generation = ++this.#loadGeneration;
		this.status = 'loading';
		this.loadError = null;
		try {
			const policy = await this.#api.read();
			if (generation !== this.#loadGeneration) return;
			this.#apply(policy);
			this.status = 'ready';
		} catch (error) {
			if (generation !== this.#loadGeneration) return;
			this.loadError = errorMessage(error, m.settings_browser_load_failed());
			this.status = 'load-failed';
		}
	}

	setDefault(kind: BrowserPolicyPermissionKind, value: BrowserPermission): void {
		this.defaults = { ...this.defaults, [kind]: value };
		this.#edited();
	}

	addRule(): string | null {
		if (!this.canAddRule) return null;
		const id = this.#createId();
		this.rules = [
			...this.rules,
			{ id, pattern: '', access: 'inherit', downloads: 'inherit', uploads: 'inherit' },
		];
		this.#edited();
		return id;
	}

	removeRule(id: string): void {
		this.rules = this.rules.filter((rule) => rule.id !== id);
		this.#edited();
	}

	setRulePattern(id: string, pattern: string): void {
		this.#updateRule(id, (rule) => ({ ...rule, pattern }));
	}

	setRulePermission(
		id: string,
		kind: BrowserPolicyPermissionKind,
		value: BrowserRulePermission,
	): void {
		this.#updateRule(id, (rule) => ({ ...rule, [kind]: value }));
	}

	async save(): Promise<boolean> {
		if (!this.canSave) return false;
		this.saving = true;
		this.saveError = null;
		this.saved = false;
		const submitted = this.#policy;
		try {
			const accepted = await this.#api.save(submitted);
			const unchanged = JSON.stringify(this.#policy) === JSON.stringify(submitted);
			if (unchanged) this.#apply(accepted);
			else this.#baseline = JSON.stringify(accepted);
			this.saved = unchanged;
			return true;
		} catch (error) {
			this.saveError = errorMessage(error, m.settings_browser_save_failed());
			return false;
		} finally {
			this.saving = false;
		}
	}

	#apply(policy: BrowserAgentPolicy): void {
		this.defaults = { ...policy.defaults };
		this.rules = draftRules(policy, this.#createId);
		this.#baseline = JSON.stringify(this.#policy);
	}

	#updateRule(id: string, update: (rule: BrowserSiteRuleDraft) => BrowserSiteRuleDraft): void {
		this.rules = this.rules.map((rule) => (rule.id === id ? update(rule) : rule));
		this.#edited();
	}

	#edited(): void {
		this.saved = false;
		this.saveError = null;
	}
}
