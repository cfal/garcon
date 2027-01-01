import {
	PREAMBLE_CONTENT_MAX_LENGTH,
	PREAMBLE_AGENT_FILTER_MAX_COUNT,
	PREAMBLE_FILE_CONTEXT_SEPARATOR,
	PREAMBLE_PATH_RULE_MAX_COUNT,
	PREAMBLE_SCRIPT_MAX_BYTES,
	PREAMBLE_TAG_FILTER_MAX_COUNT,
	PREAMBLE_TAG_MAX_CODE_POINTS,
	PREAMBLE_TITLE_MAX_CODE_POINTS,
	type ScriptPreamblePreview,
	type Preamble,
	type PreambleDefinitionInput,
	type PreambleScope,
	type PreambleTagMatchMode,
} from '$shared/preambles';
import { WorkflowSourceBuffer } from '$lib/workflows/source/workflow-source-buffer.svelte.js';
import { canonicalLfText } from '$lib/workflows/source/workflow-source-offsets.js';
import { ApiError } from '$lib/api/client.js';
import { previewScriptPreamble } from '$lib/api/preambles.js';
import type { AgentId } from '$shared/agents';
import {
	isSnippetShortName,
	snippetTemplateUsesArguments,
	SNIPPET_ARGUMENTS_MAX_LENGTH,
} from '$shared/snippets';
import { normalizeTagSlug } from '$lib/utils/tags.js';
import { createRandomId } from '$lib/utils/random-id.js';
import { effectiveExecutorId } from '$shared/executors';
import * as m from '$lib/paraglide/messages.js';

const utf8Encoder = new TextEncoder();

export interface PreamblePathRuleDraft {
	executorId?: string | null;
	readonly key: string;
	projectPath: string;
	includeNested: boolean;
}

function sameFolder(a: PreamblePathRuleDraft, b: PreamblePathRuleDraft): boolean {
	return a.projectPath === b.projectPath && effectiveExecutorId(a.executorId) === effectiveExecutorId(b.executorId);
}

export class PreambleFormState {
	id?: string;
	enabled = $state(false);
	defaultArguments = $state('');
	readonly usesArguments = $derived.by(
		() => !this.isScript && snippetTemplateUsesArguments(this.buffer.content),
	);
	title = $state('');
	snippetShortName = $state('');
	readingFile = $state(false);
	#unchanged = $state('');
	#savedScope: PreambleScope = { type: 'global' };
	scopeType = $state<'global' | 'project-paths'>('global');
	pathRules = $state<PreamblePathRuleDraft[]>([]);
	agentIds = $state<AgentId[]>([]);
	tagFilterMode = $state<PreambleTagMatchMode>('any');
	tagFilterTags = $state<string[]>([]);
	tagInput = $state('');
	tagError = $state<string | null>(null);
	saving = $state(false);
	error = $state<string | null>(null);
	readonly isScript: boolean;
	readonly buffer: WorkflowSourceBuffer;

	constructor(
		preamble: Preamble | null = null,
		python = false,
		private readonly isTaken: (shortName: string) => boolean = () => false,
	) {
		this.isScript = preamble ? preamble.script !== undefined : python;
		this.buffer = new WorkflowSourceBuffer(
			this.isScript ? 'preamble.py' : 'preamble.md',
			canonicalLfText(preamble?.script ?? preamble?.content ?? ''),
		);
		this.reset(preamble);
	}

	get titleError(): string | null {
		const title = this.title.trim();
		if (!title) return m.preambles_title_required();
		if (/\r|\n/u.test(title)) return m.preambles_title_one_line();
		if (Array.from(title).length > PREAMBLE_TITLE_MAX_CODE_POINTS) {
			return m.preambles_title_too_long();
		}
		return null;
	}

	readonly contentError = $derived.by((): string | null => {
		const text = this.buffer.content;
		if (!text.trim()) return m.preambles_content_required();
		if (this.isScript) {
			return text.length > PREAMBLE_SCRIPT_MAX_BYTES ||
				utf8Encoder.encode(text).length > PREAMBLE_SCRIPT_MAX_BYTES
				? m.preambles_script_size_limit()
				: null;
		}
		if (text.length > PREAMBLE_CONTENT_MAX_LENGTH) return m.preambles_content_too_long();
		if (this.enabled && text.includes(PREAMBLE_FILE_CONTEXT_SEPARATOR)) {
			return m.preambles_content_reserved_separator();
		}
		return null;
	});

	get snippetShortNameError(): string | null {
		if (!this.snippetShortName) return null;
		if (!isSnippetShortName(this.snippetShortName)) {
			return m.preambles_snippet_short_name_invalid();
		}
		if (this.isTaken(this.snippetShortName)) {
			return m.preambles_alias_taken({ name: this.snippetShortName });
		}
		return null;
	}

	get scopeError(): string | null {
		if (!this.enabled) return null;
		return (
			this.scopeGroupError ??
			this.pathRules.map((rule) => this.pathRuleError(rule.key)).find(Boolean) ??
			null
		);
	}

	get scopeGroupError(): string | null {
		if (this.scopeType === 'global') return null;
		if (this.pathRules.length === 0) return m.preambles_path_required();
		if (this.pathRules.length > PREAMBLE_PATH_RULE_MAX_COUNT) {
			return m.preambles_too_many_paths();
		}
		return null;
	}

	get problem(): string | null {
		if (this.usesArguments && this.defaultArguments.length > SNIPPET_ARGUMENTS_MAX_LENGTH)
			return m.snippets_default_arguments_too_long();
		return this.titleError ?? this.contentError ?? this.snippetShortNameError ?? this.scopeError;
	}

	get canSave(): boolean {
		return !this.saving && !this.readingFile && !this.problem;
	}

	readonly settingsKey = $derived.by(() => this.#settings());
	readonly hasChanges = $derived.by(
		() => this.buffer.dirty || this.settingsKey !== this.#unchanged,
	);

	get canAddPath(): boolean {
		return this.pathRules.length < PREAMBLE_PATH_RULE_MAX_COUNT;
	}

	pathRuleError(key: string): string | null {
		if (this.scopeType !== 'project-paths') return null;
		const rule = this.pathRules.find((candidate) => candidate.key === key);
		if (!rule?.projectPath.trim()) return m.preambles_path_required();
		const matchingPathCount = this.pathRules.filter((other) => sameFolder(rule, other)).length;
		if (matchingPathCount > 1) return m.preambles_duplicate_path();
		return null;
	}

	reset(preamble: Preamble | null): void {
		this.id = preamble?.id;
		this.enabled = preamble?.enabled ?? false;
		this.defaultArguments = preamble?.defaultArguments ?? '';
		this.title = preamble?.title ?? '';
		this.snippetShortName = preamble?.snippetShortName ?? '';
		this.#savedScope = preamble?.scope ?? { type: 'global' };
		this.scopeType = this.#savedScope.type;
		this.pathRules =
			preamble?.scope.type === 'project-paths'
				? preamble.scope.rules.map((rule) => ({ key: createRandomId(), ...rule }))
				: [];
		this.agentIds = preamble ? [...preamble.agentIds] : [];
		this.tagInput = '';
		this.tagError = null;
		this.tagFilterMode = preamble?.tagFilter.mode ?? 'any';
		this.tagFilterTags = preamble ? [...preamble.tagFilter.tags] : [];
		this.#unchanged = this.#settings();
	}

	#settings(): string {
		return JSON.stringify([
			this.enabled,
			this.title,
			this.snippetShortName,
			this.defaultArguments,
			this.scopeType,
			this.pathRules,
			this.agentIds,
			this.tagFilterMode,
			this.tagFilterTags,
			this.enabled ? this.tagInput.trim() : '',
		]);
	}

	addPath(projectPath = ''): string | null {
		if (this.pathRules.length >= PREAMBLE_PATH_RULE_MAX_COUNT) return null;
		const key = createRandomId();
		this.pathRules.push({ key, projectPath, includeNested: false });
		return key;
	}

	removePath(key: string): void {
		this.pathRules = this.pathRules.filter((rule) => rule.key !== key);
	}

	toggleAgent(agentId: AgentId): boolean {
		if (this.agentIds.includes(agentId)) {
			this.agentIds = this.agentIds.filter((candidate) => candidate !== agentId);
			return true;
		}
		if (this.agentIds.length >= PREAMBLE_AGENT_FILTER_MAX_COUNT) return false;
		this.agentIds = [...this.agentIds, agentId];
		return true;
	}

	addTag(): boolean {
		this.tagError = null;
		if (!this.tagInput.trim()) return true;
		const tag = normalizeTagSlug(this.tagInput);
		const invalid =
			!tag ||
			Array.from(tag).length > PREAMBLE_TAG_MAX_CODE_POINTS ||
			this.tagFilterTags.includes(tag) ||
			this.tagFilterTags.length >= PREAMBLE_TAG_FILTER_MAX_COUNT;
		if (invalid) {
			this.tagError = m.preambles_tag_filter_invalid();
			return false;
		}
		this.tagInput = '';
		this.tagFilterTags = [...this.tagFilterTags, tag];
		return true;
	}

	removeTag(tag: string): void {
		this.tagFilterTags = this.tagFilterTags.filter((candidate) => candidate !== tag);
	}

	buildDefinition(): PreambleDefinitionInput {
		const text = this.buffer.content;
		return {
			enabled: this.enabled,
			title: this.title.trim(),
			...(this.isScript
				? { content: '', script: text }
				: {
						content: text,
						...(this.usesArguments &&
							this.defaultArguments && { defaultArguments: this.defaultArguments }),
					}),
			...(this.snippetShortName && { snippetShortName: this.snippetShortName }),
			agentIds: [...this.agentIds],
			tagFilter: { mode: this.tagFilterMode, tags: [...this.tagFilterTags] },
			scope: this.#buildScope(),
		};
	}

	#buildScope(): PreambleScope {
		if (this.scopeType === 'global') return { type: 'global' };
		const valid = this.pathRules.filter((rule, index, rows) =>
			rule.projectPath.trim() && rows.findIndex((other) => sameFolder(rule, other)) === index
		);
		if (!valid.length) return this.#savedScope;
		return {
			type: 'project-paths',
			rules: valid.map((rule) => ({
				...(effectiveExecutorId(rule.executorId) === 'local'
					? {}
					: { executorId: rule.executorId }),
				projectPath: rule.projectPath,
				includeNested: rule.includeNested,
			})),
		};
	}
}

export class ScriptCheck {
	preview = $state.raw<ScriptPreamblePreview | null>(null);
	problem = $state<string | null>(null);
	checking = $state(true);
	#pending?: Promise<boolean>;

	constructor(private readonly source: string) {}

	run(): Promise<boolean> {
		return (this.#pending ??= this.#check());
	}

	async #check(): Promise<boolean> {
		try {
			this.preview = await previewScriptPreamble(this.source);
		} catch (error) {
			if (error instanceof ApiError && error.status === 400) {
				this.problem = error.message;
				return false;
			}
			this.#pending = undefined;
		} finally {
			this.checking = false;
		}
		return true;
	}
}
